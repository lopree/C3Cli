use crate::app::{ChatMessage, MessageRole};
use rusqlite::{Connection, OpenFlags, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

fn format_bucket(bucket: Option<&QuotaBucket>, include_reset: bool) -> String {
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

fn format_seconds(total_secs: i64) -> String {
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

pub fn format_token_count(n: u64) -> String {
    if n >= 1_000_000 {
        let val = n as f64 / 1_000_000.0;
        if val < 10.0 {
            format!("{val:.1}M")
        } else {
            format!("{}M", val as u64)
        }
    } else if n >= 1_000 {
        let val = n as f64 / 1_000.0;
        if val < 10.0 {
            format!("{val:.1}k")
        } else {
            format!("{}k", val as u64)
        }
    } else {
        n.to_string()
    }
}

/// Formats token counts compactly with Billion/Million/kilo suffixes (e.g. `550.2M`, `128k`, `945`).
#[cfg(test)]
pub fn format_token_compact(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.2}B", n as f64 / 1_000_000_000.0)
    } else if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        if n < 10_000 {
            format!("{:.1}k", n as f64 / 1_000.0)
        } else {
            format!("{}k", (n + 500) / 1_000)
        }
    } else {
        n.to_string()
    }
}

/// Formats token counts using standard Chinese counting units (`千` / `万` / `亿`).
pub fn format_token_cn(n: u64) -> String {
    if n >= 100_000_000 {
        format!("{:.2}亿", n as f64 / 100_000_000.0)
    } else if n >= 10_000_000 {
        format!("{:.0}万", n as f64 / 10_000.0)
    } else if n >= 10_000 {
        format!("{:.1}万", n as f64 / 10_000.0)
    } else if n >= 1_000 {
        format!("{:.1}千", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenBucketTotals {
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub step_count: u64,
    /// Estimated API value accumulated in integer nanodollars (`1 USD = 1_000_000_000`).
    pub cost_nanodollars: u64,
}

impl TokenBucketTotals {
    pub fn add_assign(&mut self, other: &Self) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(other.cache_read_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.step_count = self.step_count.saturating_add(other.step_count);
        self.cost_nanodollars = self.cost_nanodollars.saturating_add(other.cost_nanodollars);
    }

    pub fn total(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.output_tokens)
    }

    pub fn cache_hit_pct(&self) -> u64 {
        let prompt = self.input_tokens.saturating_add(self.cache_read_tokens);
        if prompt == 0 {
            0
        } else {
            ((self.cache_read_tokens as f64 / prompt as f64) * 100.0).round() as u64
        }
    }

    /// Returns the estimated API value in USD (falling back to default rates if `cost_nanodollars == 0`).
    pub fn estimated_cost_usd(&self) -> f64 {
        let nd = if self.cost_nanodollars > 0 {
            self.cost_nanodollars
        } else if self.total() > 0 {
            estimate_step_cost_nanodollars(
                "",
                self.input_tokens,
                self.cache_read_tokens,
                self.output_tokens,
            )
        } else {
            0
        };
        nd as f64 / 1_000_000_000.0
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionTokenSummary {
    pub session_id: String,
    pub totals: TokenBucketTotals,
    pub last_active_ymd: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelTokenSummary {
    pub model: String,
    pub totals: TokenBucketTotals,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenUsageSummary {
    pub all_time: TokenBucketTotals,
    pub today: TokenBucketTotals,
    pub last_7d: TokenBucketTotals,
    pub current_session: TokenBucketTotals,
    pub session_count: usize,
    pub per_session: Vec<SessionTokenSummary>,
    pub today_per_session: Vec<SessionTokenSummary>,
    pub all_time_by_model: Vec<ModelTokenSummary>,
    pub today_by_model: Vec<ModelTokenSummary>,
    pub current_session_by_model: Vec<ModelTokenSummary>,
    pub daily_totals: BTreeMap<String, u64>,
}

/// Official API rates per token in nanodollars (`1.00 USD / 1M tokens = 1_000 nanodollars / token`).
pub fn api_rates_nanodollars_per_token(model: &str) -> (u64, u64, u64) {
    let lower = model.trim().to_ascii_lowercase();
    if lower.contains("opus") {
        if lower.contains("4.") || lower.contains("-4-") {
            return (5_000, 500, 25_000);
        }
        return (4_000, 200, 20_000);
    }
    if lower.contains("sonnet") {
        return (2_000, 100, 10_000);
    }
    if lower.contains("haiku") {
        return (800, 80, 4_000);
    }
    if lower.contains("gpt-oss") || lower.contains("120b") {
        return (150, 75, 600);
    }
    if lower.contains("neon") {
        return (3_000, 150, 15_000);
    }
    if lower.contains("hydrogen") {
        return (1_500, 75, 7_500);
    }
    if lower.contains("flash") {
        return (750, 75, 3_750);
    }
    // Gemini 4 Carbon / Argon / Orchestrator / default
    (2_000, 100, 10_000)
}

/// Estimates API value for one step in nanodollars using model-specific input/cache-read/output rates.
pub fn estimate_step_cost_nanodollars(
    model: &str,
    input_tokens: u64,
    cache_read_tokens: u64,
    output_tokens: u64,
) -> u64 {
    let (in_nd, cache_nd, out_nd) = api_rates_nanodollars_per_token(model);
    let total_nd = (input_tokens as u128) * (in_nd as u128)
        + (cache_read_tokens as u128) * (cache_nd as u128)
        + (output_tokens as u128) * (out_nd as u128);
    total_nd.min(u64::MAX as u128) as u64
}

/// Formats an API USD value compactly (e.g. `$0.00`, `$0.0038`, `$206.42`, `$1.25k`).
pub fn format_api_cost_usd(usd: f64) -> String {
    if !usd.is_finite() || usd <= 0.0 {
        return "$0.00".to_string();
    }
    if usd < 0.01 {
        format!("${usd:.4}")
    } else if usd < 1_000.0 {
        format!("${usd:.2}")
    } else if usd < 1_000_000.0 {
        format!("${:.2}k", usd / 1_000.0)
    } else {
        format!("${:.2}M", usd / 1_000_000.0)
    }
}

/// Formats an API CNY value compactly (e.g. `¥0.00`, `¥12.34`, `¥1379`, `¥12.5k`).
pub fn format_api_cost_cny(cny: f64) -> String {
    if !cny.is_finite() || cny <= 0.0 {
        return "¥0.00".to_string();
    }
    if cny < 0.01 {
        format!("¥{cny:.3}")
    } else if cny < 100.0 {
        format!("¥{cny:.2}")
    } else if cny < 10_000.0 {
        format!("¥{cny:.0}")
    } else if cny < 1_000_000.0 {
        format!("¥{:.1}k", cny / 1_000.0)
    } else {
        format!("¥{:.2}M", cny / 1_000_000.0)
    }
}

/// Formats token throughput in `tok/s` (lowercase `tok/s`, strictly avoiding `"Token"`).
pub fn format_token_speed(tps: Option<f64>) -> String {
    match tps {
        Some(v) if v.is_finite() && v >= 1000.0 => format!("{:.1}k tok/s", v / 1000.0),
        Some(v) if v.is_finite() && v >= 10.0 => format!("{v:.0} tok/s"),
        Some(v) if v.is_finite() && v > 0.0 => format!("{v:.1} tok/s"),
        _ => "-- tok/s".to_string(),
    }
}

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Atomically writes `bytes` to `path` via a unique same-directory temp file (`write_all` +
/// `sync_data` + `rename`), removing the temp file on any failure.
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let base_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("atomic");
    let pid = std::process::id();

    let (mut file, tmp_path) = loop {
        let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".{base_name}.tmp.{pid}.{seq}");
        let candidate = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join(&tmp_name),
            _ => PathBuf::from(&tmp_name),
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => break (f, candidate),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    };

    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_data()) {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    drop(file);

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

pub(crate) fn load_json_opt<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim_start_matches('\u{FEFF}');
    serde_json::from_str::<T>(trimmed).ok()
}

pub(crate) fn load_json_or_default<T: DeserializeOwned + Default>(path: &Path) -> T {
    load_json_opt(path).unwrap_or_default()
}

pub(crate) fn save_json_atomic<T: Serialize + ?Sized>(path: &Path, value: &T) -> io::Result<()> {
    let mut buf = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    buf.push(b'\n');
    atomic_write_bytes(path, &buf)
}

pub(crate) fn save_json_compact_atomic<T: Serialize + ?Sized>(
    path: &Path,
    value: &T,
) -> io::Result<()> {
    let buf = serde_json::to_vec(value).map_err(io::Error::other)?;
    atomic_write_bytes(path, &buf)
}

pub fn antigravity_cli_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".gemini").join("antigravity-cli"))
}

/// Resolves `~/.gemini/config`, the machine-local Antigravity customization root.
pub fn antigravity_config_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".gemini").join("config"))
}

/// Default starter template written when `~/.gemini/config/HUMAN.md` is created.
pub const HUMAN_PROFILE_TEMPLATE: &str = "# About Me (个人档案 / HUMAN.md)\n\n\
> 用于记录关于你的个人背景、常用习惯与偏好。在任意会话中可通过 `@~/.gemini/config/HUMAN.md` 引用；\
若希望所有新会话自动加载，可在 `~/.gemini/config/GEMINI.md` 中添加 `@[About Me](~/.gemini/config/HUMAN.md)`。\n\n\
## 基本信息\n- 称呼：\n- 职业 / 主要领域：\n\n\
## 沟通与输出偏好\n- 语言：简体中文\n\n\
## 当前关注的项目与目标\n- \n";

/// Default starter template written when `~/.gemini/config/GEMINI.md` is created.
pub const GLOBAL_RULES_TEMPLATE: &str = "# Global Agent Rules\n\n";

/// Ensures `HUMAN.md` exists inside `config_dir` with a starter template if absent.
pub fn ensure_human_profile_in_dir(config_dir: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(config_dir)?;
    let path = config_dir.join("HUMAN.md");
    if !path.exists() {
        atomic_write_bytes(&path, HUMAN_PROFILE_TEMPLATE.as_bytes())?;
    }
    Ok(path)
}

/// Ensures `GEMINI.md` exists inside `config_dir` if absent and returns its path.
pub fn ensure_global_rules_in_dir(config_dir: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(config_dir)?;
    let path = config_dir.join("GEMINI.md");
    if !path.exists() {
        atomic_write_bytes(&path, GLOBAL_RULES_TEMPLATE.as_bytes())?;
    }
    Ok(path)
}

/// Ensures `skills/` directory exists inside `config_dir` and returns its path.
pub fn ensure_global_skills_dir_in_dir(config_dir: &Path) -> io::Result<PathBuf> {
    let dir = config_dir.join("skills");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn default_db_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|dir| dir.join("conversation_summaries.db"))
}

pub fn load_default_model() -> String {
    let Some(path) = antigravity_cli_dir().map(|d| d.join("settings.json")) else {
        return "Gemini".into();
    };
    let Some(val) = load_json_opt::<serde_json::Value>(&path) else {
        return "Gemini".into();
    };
    val.get("model")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Gemini")
        .to_string()
}

/// A model family and its selectable effort/reasoning tiers ("挡位").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFamilySpec {
    pub family: String,
    pub tiers: Vec<String>,
    pub default_tier_idx: usize,
    /// True when the user can switch among 2+ tiers; false for fixed single-tier models.
    pub has_multi_tiers: bool,
}

impl ModelFamilySpec {
    pub fn compose_name(&self, tier_idx: usize) -> String {
        if self.tiers.is_empty() {
            self.family.clone()
        } else {
            let idx = tier_idx.min(self.tiers.len() - 1);
            format!("{} ({})", self.family, self.tiers[idx])
        }
    }

    pub fn tier_label(&self, tier_idx: usize) -> &str {
        if self.tiers.is_empty() {
            "默认"
        } else {
            let idx = tier_idx.min(self.tiers.len() - 1);
            self.tiers[idx].as_str()
        }
    }
}

/// Concise Chinese description of each Antigravity CLI reasoning/effort tier ("挡位").
pub fn tier_description(tier: &str) -> &'static str {
    match tier {
        "Low" => "轻量极速 · 低延迟省配额",
        "Medium" => "日常均衡 · 速度与质量兼顾",
        "High" => "深度推理 · 适合复杂代码与架构",
        "XHigh" | "Max" => "极限推演 · 最高推理算力预算",
        "Thinking" => "专项思维链 · 固定单挡模式",
        "Neon" | "Carbon" | "Argon" => "多智能体编排模型挡位",
        _ => "标准推理挡位",
    }
}

/// Discovered `(id, label)` entry returned by `agy --output-format json models`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredAgyModel {
    pub id: String,
    pub label: String,
}

#[cfg(not(test))]
static DISCOVERED_MODELS_CACHE: OnceLock<Mutex<Vec<DiscoveredAgyModel>>> = OnceLock::new();

#[cfg(not(test))]
fn discovered_models_cache_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|d| d.join("ratatui_models_cache.json"))
}

#[cfg(not(test))]
fn load_discovered_models_from_disk() -> Vec<DiscoveredAgyModel> {
    let Some(path) = discovered_models_cache_path() else {
        return Vec::new();
    };
    load_json_or_default(&path)
}

/// Populates the in-memory dynamic model registry once from `~/.gemini/antigravity-cli/ratatui_models_cache.json`.
#[cfg(not(test))]
pub fn init_discovered_models_from_cache() {
    DISCOVERED_MODELS_CACHE.get_or_init(|| Mutex::new(load_discovered_models_from_disk()));
}

fn current_discovered_models() -> Vec<DiscoveredAgyModel> {
    #[cfg(test)]
    {
        Vec::new()
    }
    #[cfg(not(test))]
    {
        let cell =
            DISCOVERED_MODELS_CACHE.get_or_init(|| Mutex::new(load_discovered_models_from_disk()));
        cell.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

/// Updates the in-memory dynamic model registry and persists it to `ratatui_models_cache.json`.
pub fn store_discovered_models_cache(models: &[DiscoveredAgyModel]) {
    #[cfg(not(test))]
    if !models.is_empty() {
        let cell = DISCOVERED_MODELS_CACHE.get_or_init(|| Mutex::new(Vec::new()));
        if let Ok(mut guard) = cell.lock() {
            *guard = models.to_vec();
        }
        if let Some(path) = discovered_models_cache_path() {
            let _ = save_json_atomic(&path, models);
        }
    }
    #[cfg(test)]
    let _ = models;
}

/// Strips ANSI CSI/OSC escape sequences and collapses terminal `\r` spinner overwrites.
pub fn clean_cli_terminal_output(raw: &str) -> String {
    let mut no_ansi = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            i += 1;
            if i >= bytes.len() {
                break;
            }
            match bytes[i] {
                b'[' => {
                    i += 1;
                    while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                }
                b']' => {
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                _ => {
                    i += 1;
                }
            }
            continue;
        }
        let ch = raw[i..].chars().next().unwrap();
        no_ansi.push(ch);
        i += ch.len_utf8();
    }

    let normalized = no_ansi.replace("\r\n", "\n");
    let mut kept = Vec::new();
    for line in normalized.lines() {
        let final_seg = if line.contains('\r') {
            line.rsplit('\r')
                .find(|seg| !seg.trim().is_empty())
                .unwrap_or("")
        } else {
            line
        };
        let trimmed = final_seg.trim();
        if !trimmed.is_empty() {
            kept.push(trimmed.to_string());
        }
    }
    kept.join("\n")
}

/// Parses JSON or tab-separated output from `agy --output-format json models`.
pub fn parse_agy_models_output(raw: &str) -> Vec<DiscoveredAgyModel> {
    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();

    let push_entry =
        |id: &str, label: &str, out: &mut Vec<DiscoveredAgyModel>, seen: &mut HashSet<String>| {
            let clean_id = id.trim();
            let clean_label = label.trim();
            if !clean_id.is_empty() && !clean_label.is_empty() && seen.insert(clean_id.to_string())
            {
                out.push(DiscoveredAgyModel {
                    id: clean_id.to_string(),
                    label: clean_label.to_string(),
                });
            }
        };

    let parse_tsv_block = |text: &str,
                           out: &mut Vec<DiscoveredAgyModel>,
                           seen: &mut HashSet<String>| {
        for line in text.lines() {
            if let Some((id, label)) = line.split_once('\t') {
                let id_t = id.trim();
                let label_t = label.trim();
                if !id_t.is_empty() && !id_t.chars().any(char::is_whitespace) && !label_t.is_empty()
                {
                    push_entry(id_t, label_t, out, seen);
                }
            }
        }
    };

    for line in raw.replace("\r\n", "\n").lines() {
        for seg in line.split('\r') {
            let trimmed = seg.trim();
            if !trimmed.starts_with('{') {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
                let models_arr = val
                    .pointer("/command/data/models")
                    .and_then(|v| v.as_array())
                    .or_else(|| val.get("models").and_then(|v| v.as_array()));
                if let Some(arr) = models_arr {
                    for item in arr {
                        let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        let label = item.get("label").and_then(|v| v.as_str()).unwrap_or("");
                        push_entry(id, label, &mut out, &mut seen_ids);
                    }
                }
                if out.is_empty()
                    && let Some(resp) = val.get("response").and_then(|v| v.as_str())
                {
                    parse_tsv_block(resp, &mut out, &mut seen_ids);
                }
            }
        }
    }

    if out.is_empty() {
        let cleaned = clean_cli_terminal_output(raw);
        parse_tsv_block(&cleaned, &mut out, &mut seen_ids);
    }

    out
}

/// Resolves a model display name (e.g. `"Gemini 4 Neon (High)"`) against `discovered` first, then static mappings.
pub fn model_display_to_agy_slug_with_discovered(
    discovered: &[DiscoveredAgyModel],
    display_name: &str,
) -> Option<String> {
    let trimmed = display_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(found) = discovered
        .iter()
        .find(|m| m.label.eq_ignore_ascii_case(trimmed) || m.id.eq_ignore_ascii_case(trimmed))
    {
        return Some(found.id.clone());
    }

    let exact = match trimmed {
        "Gemini 4 Hydrogen (Low)" => "gemini-4-hydrogen-low",
        "Gemini 4 Hydrogen (Medium)" => "gemini-4-hydrogen-medium",
        "Gemini 4 Hydrogen (High)" => "gemini-4-hydrogen-high",
        "Gemini 4 Hydrogen (XHigh)" => "gemini-4-hydrogen-xhigh",
        "Gemini 4 Neon (Low)" => "gemini-4-neon-low",
        "Gemini 4 Neon (Medium)" => "gemini-4-neon-medium",
        "Gemini 4 Neon (High)" => "gemini-4-neon-high",
        "Gemini 4 Neon (XHigh)" => "gemini-4-neon-xhigh",
        "Gemini 4 Carbon (Low)" => "gemini-4-carbon-low",
        "Gemini 4 Carbon (Medium)" => "gemini-4-carbon-medium",
        "Gemini 4 Carbon (High)" => "gemini-4-carbon-high",
        "Gemini 4 Argon (Low)" => "gemini-4-argon-low",
        "Gemini 4 Argon (Medium)" => "gemini-4-argon-medium",
        "Gemini 4 Argon (High)" => "gemini-4-argon-high",
        "Gemini 3.8 Flash (Low)" => "gemini-3.8-flash-low",
        "Gemini 3.8 Flash (Medium)" => "gemini-3.8-flash-medium",
        "Gemini 3.8 Flash (High)" => "gemini-3.8-flash-high",
        "Claude Opus 5.5 (Low)" => "claude-opus-5-5-low",
        "Claude Opus 5.5 (Medium)" => "claude-opus-5-5-medium",
        "Claude Opus 5.5 (High)" => "claude-opus-5-5-high",
        "Claude Sonnet 5.5 (Low)" => "claude-sonnet-5-5-low",
        "Claude Sonnet 5.5 (Medium)" => "claude-sonnet-5-5-medium",
        "Claude Sonnet 5.5 (High)" => "claude-sonnet-5-5-high",
        "Orchestrator (Neon)" => "gemini-pro-orchestrator-neon",
        "Orchestrator (Carbon)" => "gemini-pro-orchestrator",
        "Orchestrator (Argon)" => "gemini-pro-orchestrator-argon",
        "GPT-OSS 120B (Medium)" => "gpt-oss-120b-medium",
        other => {
            if !other.contains(' ') {
                return Some(other.to_string());
            }
            return None;
        }
    };
    Some(exact.to_string())
}

/// Maps UI display model names (from `settings.json` / `ModelPicker`) to exact `agy --model` CLI slugs.
pub fn model_display_to_agy_slug(display_name: &str) -> Option<String> {
    model_display_to_agy_slug_with_discovered(&current_discovered_models(), display_name)
}

/// Splits `"Gemini 4 Hydrogen (High)"` into `("Gemini 4 Hydrogen", Some("High"))`.
pub fn split_model_and_tier(full_name: &str) -> (&str, Option<&str>) {
    let trimmed = full_name.trim();
    if let Some(open_idx) = trimmed.rfind(" (")
        && let Some(inner) = trimmed[open_idx + 2..].strip_suffix(')')
    {
        let fam = trimmed[..open_idx].trim();
        let tier = inner.trim();
        if !fam.is_empty() && !tier.is_empty() {
            return (fam, Some(tier));
        }
    }
    (trimmed, None)
}

fn standard_effort_rank(tier: &str) -> Option<u8> {
    match tier.to_ascii_lowercase().as_str() {
        "low" => Some(0),
        "medium" => Some(1),
        "high" => Some(2),
        "xhigh" => Some(3),
        "max" => Some(4),
        _ => None,
    }
}

fn static_baseline_model_catalog() -> Vec<ModelFamilySpec> {
    vec![
        ModelFamilySpec {
            family: "Gemini 4 Hydrogen".into(),
            tiers: vec!["Low".into(), "Medium".into(), "High".into(), "XHigh".into()],
            default_tier_idx: 2, // High
            has_multi_tiers: true,
        },
        ModelFamilySpec {
            family: "Gemini 4 Neon".into(),
            tiers: vec!["Low".into(), "Medium".into(), "High".into(), "XHigh".into()],
            default_tier_idx: 2, // High
            has_multi_tiers: true,
        },
        ModelFamilySpec {
            family: "Gemini 4 Carbon".into(),
            tiers: vec!["Low".into(), "Medium".into(), "High".into()],
            default_tier_idx: 1, // Medium
            has_multi_tiers: true,
        },
        ModelFamilySpec {
            family: "Gemini 4 Argon".into(),
            tiers: vec!["Low".into(), "Medium".into(), "High".into()],
            default_tier_idx: 1, // Medium
            has_multi_tiers: true,
        },
        ModelFamilySpec {
            family: "Gemini 3.8 Flash".into(),
            tiers: vec!["Low".into(), "Medium".into(), "High".into()],
            default_tier_idx: 2, // High
            has_multi_tiers: true,
        },
        ModelFamilySpec {
            family: "Claude Opus 5.5".into(),
            tiers: vec!["Low".into(), "Medium".into(), "High".into()],
            default_tier_idx: 2, // High
            has_multi_tiers: true,
        },
        ModelFamilySpec {
            family: "Claude Sonnet 5.5".into(),
            tiers: vec!["Low".into(), "Medium".into(), "High".into()],
            default_tier_idx: 2, // High
            has_multi_tiers: true,
        },
        ModelFamilySpec {
            family: "Orchestrator".into(),
            tiers: vec!["Carbon".into(), "Argon".into(), "Neon".into()],
            default_tier_idx: 0,
            has_multi_tiers: true,
        },
        ModelFamilySpec {
            family: "GPT-OSS 120B".into(),
            tiers: vec!["Medium".into()],
            default_tier_idx: 0,
            has_multi_tiers: false,
        },
    ]
}

/// Builds a model catalog from `discovered` (falling back to the static catalog when empty),
/// then merges any custom `current` / `default_model`.
pub fn build_model_catalog_with_discovered(
    discovered: &[DiscoveredAgyModel],
    current: &str,
    default_model: &str,
) -> Vec<ModelFamilySpec> {
    let mut catalog: Vec<ModelFamilySpec> = if discovered.is_empty() {
        static_baseline_model_catalog()
    } else {
        struct FamAccum {
            family: String,
            tiers: Vec<String>,
            first_seen_tier: Option<String>,
        }
        let mut accums: Vec<FamAccum> = Vec::new();
        for item in discovered {
            let label = item.label.trim();
            if label.is_empty() {
                continue;
            }
            let (fam, tier_opt) = split_model_and_tier(label);
            if fam.is_empty() {
                continue;
            }
            if let Some(entry) = accums.iter_mut().find(|a| a.family == fam) {
                if let Some(t) = tier_opt
                    && !entry.tiers.iter().any(|x| x == t)
                {
                    entry.tiers.push(t.to_string());
                }
            } else {
                let mut tiers = Vec::new();
                if let Some(t) = tier_opt {
                    tiers.push(t.to_string());
                }
                accums.push(FamAccum {
                    family: fam.to_string(),
                    tiers,
                    first_seen_tier: tier_opt.map(ToOwned::to_owned),
                });
            }
        }
        if accums.is_empty() {
            static_baseline_model_catalog()
        } else {
            accums
                .into_iter()
                .map(|mut a| {
                    if a.tiers.len() > 1
                        && a.tiers.iter().all(|t| standard_effort_rank(t).is_some())
                    {
                        a.tiers
                            .sort_by_key(|t| standard_effort_rank(t).unwrap_or(99));
                    }
                    let default_tier_idx = if a
                        .first_seen_tier
                        .as_deref()
                        .is_some_and(|t| t.eq_ignore_ascii_case("Low"))
                        && let Some(high_idx) =
                            a.tiers.iter().position(|t| t.eq_ignore_ascii_case("High"))
                    {
                        high_idx
                    } else if let Some(first) = &a.first_seen_tier {
                        a.tiers.iter().position(|t| t == first).unwrap_or(0)
                    } else {
                        0
                    };
                    let has_multi_tiers = a.tiers.len() > 1;
                    ModelFamilySpec {
                        family: a.family,
                        tiers: a.tiers,
                        default_tier_idx,
                        has_multi_tiers,
                    }
                })
                .collect()
        }
    };

    for extra in [default_model.trim(), current.trim()] {
        if extra.is_empty() {
            continue;
        }
        let (fam, tier_opt) = split_model_and_tier(extra);
        if let Some(existing) = catalog.iter_mut().find(|c| c.family == fam) {
            if let Some(t) = tier_opt
                && !existing.tiers.iter().any(|x| x == t)
            {
                existing.tiers.push(t.to_string());
                existing.has_multi_tiers = existing.tiers.len() > 1;
            }
        } else {
            let tiers = tier_opt.map(|t| vec![t.to_string()]).unwrap_or_default();
            catalog.insert(
                0,
                ModelFamilySpec {
                    family: fam.to_string(),
                    tiers,
                    default_tier_idx: 0,
                    has_multi_tiers: false,
                },
            );
        }
    }

    catalog
}

/// Builds the structured Antigravity CLI model catalog matching `agy models` (grouping multi-tier
/// models cleanly while keeping single-tier models distinct), and merges any custom `current` / `default_model`.
pub fn build_model_catalog(current: &str, default_model: &str) -> Vec<ModelFamilySpec> {
    build_model_catalog_with_discovered(&current_discovered_models(), current, default_model)
}

/// Finds `(family_idx, tier_indices_per_family)` for initializing the model picker UI.
pub fn init_picker_selection(
    catalog: &[ModelFamilySpec],
    active_model: &str,
) -> (usize, Vec<usize>) {
    let mut tier_indices: Vec<usize> = catalog.iter().map(|c| c.default_tier_idx).collect();
    let (fam, tier_opt) = split_model_and_tier(active_model);

    let mut active_fam_idx = 0usize;
    if let Some(f_idx) = catalog.iter().position(|c| c.family == fam) {
        active_fam_idx = f_idx;
        if let Some(t) = tier_opt
            && let Some(t_idx) = catalog[f_idx].tiers.iter().position(|x| x == t)
        {
            tier_indices[f_idx] = t_idx;
        }
    }
    (active_fam_idx, tier_indices)
}

/// Orchestrator Planner & Executor model + thinking effort config saved under `"orchestrator"`
/// in `~/.gemini/antigravity-cli/settings.json` (supported by `agy 1.5.14+`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchestratorConfig {
    pub planner: String,
    pub executor: String,
}

impl Default for OrchestratorConfig {
    fn default() -> Self {
        Self {
            planner: "Gemini 4 Neon (High)".to_string(),
            executor: "Gemini 3.8 Flash (High)".to_string(),
        }
    }
}

impl OrchestratorConfig {
    pub fn to_settings_override_json(&self) -> String {
        serde_json::json!({
            "orchestrator": {
                "planner": self.planner,
                "executor": self.executor,
            }
        })
        .to_string()
    }
}

pub fn is_orchestrator_model(model_name: &str) -> bool {
    let (fam, _) = split_model_and_tier(model_name);
    fam.eq_ignore_ascii_case("Orchestrator")
        || model_name.to_ascii_lowercase().contains("orchestrator")
}

pub fn orchestrator_variant_to_planner_family(variant: &str) -> &'static str {
    match variant.trim().to_ascii_lowercase().as_str() {
        "neon" => "Gemini 4 Neon",
        "argon" => "Gemini 4 Argon",
        "hydrogen" => "Gemini 4 Hydrogen",
        _ => "Gemini 4 Carbon",
    }
}

pub fn planner_family_to_orchestrator_variant(family: &str) -> Option<&'static str> {
    let lower = family.trim().to_ascii_lowercase();
    if lower.contains("neon") {
        Some("Neon")
    } else if lower.contains("argon") {
        Some("Argon")
    } else if lower.contains("carbon") {
        Some("Carbon")
    } else {
        None
    }
}

pub fn load_orchestrator_config_from_path(path: &Path) -> OrchestratorConfig {
    let mut cfg = OrchestratorConfig::default();
    let Ok(raw) = fs::read_to_string(path) else {
        return cfg;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return cfg;
    };
    if let Some(model_str) = val.get("model").and_then(|v| v.as_str())
        && is_orchestrator_model(model_str)
        && let (_, Some(variant)) = split_model_and_tier(model_str)
    {
        let fam = orchestrator_variant_to_planner_family(variant);
        cfg.planner = format!("{fam} (High)");
    }
    if let Some(orch) = val.get("orchestrator").and_then(|v| v.as_object()) {
        if let Some(p) = orch.get("planner").and_then(|v| v.as_str()).map(str::trim)
            && !p.is_empty()
        {
            cfg.planner = p.to_string();
        }
        if let Some(e) = orch.get("executor").and_then(|v| v.as_str()).map(str::trim)
            && !e.is_empty()
        {
            cfg.executor = e.to_string();
        }
    }
    cfg
}

pub fn load_orchestrator_config() -> OrchestratorConfig {
    antigravity_cli_dir()
        .map(|d| load_orchestrator_config_from_path(&d.join("settings.json")))
        .unwrap_or_default()
}

pub fn save_orchestrator_config_to_path(path: &Path, cfg: &OrchestratorConfig) -> io::Result<()> {
    let mut root = if path.exists() {
        load_json_opt::<serde_json::Value>(path).unwrap_or_else(|| serde_json::json!({}))
    } else {
        serde_json::json!({})
    };

    if let Some(obj) = root.as_object_mut() {
        obj.insert(
            "orchestrator".to_string(),
            serde_json::json!({
                "planner": cfg.planner,
                "executor": cfg.executor,
            }),
        );
        save_json_atomic(path, &root)?;
    }
    Ok(())
}

pub fn save_orchestrator_config(cfg: &OrchestratorConfig) -> io::Result<()> {
    let Some(path) = antigravity_cli_dir().map(|d| d.join("settings.json")) else {
        return Ok(());
    };
    save_orchestrator_config_to_path(&path, cfg)
}

/// Persists the chosen default model into `~/.gemini/antigravity-cli/settings.json` without losing other keys.
pub fn save_default_model(new_model: &str) -> io::Result<()> {
    let Some(path) = antigravity_cli_dir().map(|d| d.join("settings.json")) else {
        return Ok(());
    };
    let mut root = if path.exists() {
        load_json_opt::<serde_json::Value>(&path).unwrap_or_else(|| serde_json::json!({}))
    } else {
        serde_json::json!({})
    };

    if let Some(obj) = root.as_object_mut() {
        obj.insert(
            "model".to_string(),
            serde_json::Value::String(new_model.to_string()),
        );
        save_json_atomic(&path, &root)?;
    }
    Ok(())
}

/// Generates an RFC 4122 v4 UUID using Linux kernel `/proc/sys/kernel/random/uuid` (with deterministic-safe fallback).
pub fn generate_session_uuid() -> String {
    if let Ok(raw) = fs::read_to_string("/proc/sys/kernel/random/uuid") {
        let trimmed = raw.trim();
        if trimmed.len() == 36 {
            return trimmed.to_string();
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(1);
    let pid = std::process::id() as u128;
    let mixed = nanos ^ (pid << 48);
    format!(
        "{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
        (mixed >> 96) as u32,
        ((mixed >> 80) & 0xffff) as u16,
        ((mixed >> 68) & 0x0fff) as u16,
        ((mixed >> 56) & 0x0fff) as u16,
        (mixed & 0xffff_ffff_ffff) as u64
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedSessionRecord {
    pub workspace: String,
    pub title: String,
    pub created_at: String,
}

fn load_created_sessions_in_dir(base_dir: &Path) -> BTreeMap<String, CreatedSessionRecord> {
    load_json_or_default(&base_dir.join("ratatui_created_sessions.json"))
}

fn save_created_sessions_in_dir(
    base_dir: &Path,
    records: &BTreeMap<String, CreatedSessionRecord>,
) -> io::Result<()> {
    save_json_atomic(&base_dir.join("ratatui_created_sessions.json"), records)
}

fn inspect_transcript_fallback(
    base_dir: &Path,
    session_id: &str,
) -> Option<(usize, String, String)> {
    let path = transcript_path_in_dir(base_dir, session_id);
    let meta = fs::metadata(&path).ok()?;
    if meta.len() == 0 {
        return None;
    }
    let file = File::open(&path).ok()?;
    let mut count = 0usize;
    let mut last_created_iso = String::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        count += 1;
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
            && let Some(ts) = val.get("created_at").and_then(|v| v.as_str())
            && !ts.trim().is_empty()
        {
            last_created_iso = ts.trim().to_string();
        }
    }
    if count == 0 {
        return None;
    }
    let raw_iso = if !last_created_iso.is_empty() {
        last_created_iso
    } else if let Ok(modified) = meta.modified()
        && let Ok(dur) = modified.duration_since(UNIX_EPOCH)
    {
        let secs = dur.as_secs() as i64;
        let days = secs.div_euclid(86_400);
        let tod = secs.rem_euclid(86_400);
        let (y, m, d) = civil_from_days(days);
        format!(
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
            tod / 3600,
            (tod % 3600) / 60,
            tod % 60
        )
    } else {
        now_local_datetime_str().replace(' ', "T")
    };
    let local_dt = format_iso_local_datetime(&raw_iso);
    let db_dt = raw_iso
        .replace('T', " ")
        .strip_suffix('Z')
        .map(|s| format!("{s}+00:00"))
        .unwrap_or_else(|| raw_iso.replace('T', " "));
    Some((count, local_dt, db_dt))
}

/// Creates a brand-new session bound to `workspace` inside `base_dir`, recording it in
/// `brain/`, `conversation_summaries.db`, and `ratatui_created_sessions.json`.
pub fn create_session_in_dir(
    base_dir: &Path,
    workspace: &str,
    title: &str,
) -> io::Result<SessionItem> {
    let session_id = generate_session_uuid();
    validate_session_id(&session_id)?;
    let updated_local = now_local_datetime_str();
    let item = SessionItem {
        id: session_id.clone(),
        title: title.to_string(),
        preview: String::new(),
        workspace: workspace.to_string(),
        updated_at: updated_local.clone(),
    };

    let logs_dir = base_dir
        .join("brain")
        .join(&session_id)
        .join(".system_generated")
        .join("logs");
    let _ = fs::create_dir_all(logs_dir);

    let mut created = load_created_sessions_in_dir(base_dir);
    created.insert(
        session_id.clone(),
        CreatedSessionRecord {
            workspace: workspace.to_string(),
            title: title.to_string(),
            created_at: updated_local,
        },
    );
    let _ = save_created_sessions_in_dir(base_dir, &created);

    let db_path = base_dir.join("conversation_summaries.db");
    if db_path.exists()
        && let Ok(conn) = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
    {
        let ws_uris_json = encode_workspace_uris_json(workspace);
        let app_dir = base_dir.to_string_lossy().into_owned();
        let _ = conn.execute(
            "INSERT OR REPLACE INTO conversation_summaries (
                conversation_id, title, preview, step_count,
                last_modified_time, workspace_uris, status, source,
                project_id, agent_name, parent_conversation_id, nesting_depth,
                battle_id, winning_conversation_id, not_fully_idle, killed,
                last_user_input_time, last_user_input_step_index, app_data_dir, group_id
             ) VALUES (
                ?1, ?2, '', 0,
                strftime('%Y-%m-%d %H:%M:%f+00:00', 'now'), ?3, 'DONE', 'ratatui-anticli',
                '', '', '', 0,
                '', '', 0, 0,
                strftime('%Y-%m-%d %H:%M:%f+00:00', 'now'), -1, ?4, ''
             )",
            params![session_id, title, ws_uris_json, app_dir],
        );
    }

    Ok(item)
}

/// Creates a brand-new session bound to `workspace` and persists it in `brain/` + `conversation_summaries.db`.
pub fn create_session_in_storage(workspace: &str, title: &str) -> io::Result<SessionItem> {
    let Some(base_dir) = antigravity_cli_dir() else {
        let session_id = generate_session_uuid();
        validate_session_id(&session_id)?;
        return Ok(SessionItem {
            id: session_id,
            title: title.to_string(),
            preview: String::new(),
            workspace: workspace.to_string(),
            updated_at: now_local_datetime_str(),
        });
    };
    create_session_in_dir(&base_dir, workspace, title)
}

/// Returns `ratatui_session_titles.json` path storing authoritative user-renamed session titles.
#[allow(dead_code)]
pub fn session_titles_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|d| d.join("ratatui_session_titles.json"))
}

pub fn load_custom_session_titles_in_dir(base_dir: &Path) -> BTreeMap<String, String> {
    let path = base_dir.join("ratatui_session_titles.json");
    let Some(parsed) = load_json_opt::<BTreeMap<String, String>>(&path) else {
        return BTreeMap::new();
    };
    parsed
        .into_iter()
        .filter_map(|(k, v)| {
            let kt = k.trim();
            let vt = v.trim();
            if kt.is_empty() || vt.is_empty() {
                None
            } else {
                Some((kt.to_string(), vt.to_string()))
            }
        })
        .collect()
}

pub fn save_custom_session_titles_in_dir(
    base_dir: &Path,
    titles: &BTreeMap<String, String>,
) -> io::Result<()> {
    save_json_atomic(&base_dir.join("ratatui_session_titles.json"), titles)
}

/// Returns `~/.gemini/antigravity-cli/ratatui_outline_labels.json` storing custom outline labels per session & turn.
pub fn custom_outline_labels_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|d| d.join("ratatui_outline_labels.json"))
}

pub fn load_custom_outline_labels_from_path(
    path: &Path,
) -> HashMap<String, HashMap<usize, String>> {
    let Some(parsed) = load_json_opt::<HashMap<String, HashMap<String, String>>>(path) else {
        return HashMap::new();
    };
    parsed
        .into_iter()
        .filter_map(|(sid, turns)| {
            let sid_t = sid.trim();
            if sid_t.is_empty() {
                return None;
            }
            let mapped: HashMap<usize, String> = turns
                .into_iter()
                .filter_map(|(idx_str, lbl)| {
                    let idx = idx_str.trim().parse::<usize>().ok()?;
                    let cleaned = lbl.split_whitespace().collect::<Vec<_>>().join(" ");
                    if cleaned.is_empty() {
                        None
                    } else {
                        Some((idx, cleaned))
                    }
                })
                .collect();
            if mapped.is_empty() {
                None
            } else {
                Some((sid_t.to_string(), mapped))
            }
        })
        .collect()
}

pub fn save_custom_outline_labels_to_path(
    path: &Path,
    labels: &HashMap<String, HashMap<usize, String>>,
) -> io::Result<()> {
    let ordered: BTreeMap<&str, BTreeMap<usize, &str>> = labels
        .iter()
        .filter(|(_, m)| !m.is_empty())
        .map(|(sid, turns)| {
            let inner: BTreeMap<usize, &str> =
                turns.iter().map(|(&idx, v)| (idx, v.as_str())).collect();
            (sid.as_str(), inner)
        })
        .collect();
    save_json_atomic(path, &ordered)
}

#[cfg_attr(test, allow(dead_code))]
pub fn load_custom_outline_labels() -> HashMap<String, HashMap<usize, String>> {
    custom_outline_labels_path()
        .map(|p| load_custom_outline_labels_from_path(&p))
        .unwrap_or_default()
}

#[cfg_attr(test, allow(dead_code))]
pub fn save_custom_outline_labels(
    labels: &HashMap<String, HashMap<usize, String>>,
) -> io::Result<()> {
    let Some(path) = custom_outline_labels_path() else {
        return Ok(());
    };
    save_custom_outline_labels_to_path(&path, labels)
}

fn format_pbtxt_title(new_title: &str) -> String {
    let normalized = new_title.replace(['\r', '\n'], " ");
    let clean = normalized.trim();
    let escaped = clean.replace('\\', "\\\\").replace('"', "\\\"");
    format!("title:\"{escaped}\"\n")
}

fn trim_ascii_start_bytes(mut s: &[u8]) -> &[u8] {
    while let Some((&b, rest)) = s.split_first() {
        if b == b' ' || b == b'\t' {
            s = rest;
        } else {
            break;
        }
    }
    s
}

/// Parses a `title: "..."` field from an Antigravity `.pbtxt` annotation file,
/// supporting both raw UTF-8 strings and Protobuf TextFormat escapes (`\"`, `\\`, `\n`, `\xHH`, octal `\347`).
pub fn parse_pbtxt_title(raw: &[u8]) -> Option<String> {
    for raw_line in raw.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        let line = trim_ascii_start_bytes(line);
        if line.is_empty() || line.starts_with(b"#") {
            continue;
        }
        let Some(after_key) = line.strip_prefix(b"title") else {
            continue;
        };
        if after_key
            .first()
            .is_some_and(|&b| b != b' ' && b != b'\t' && b != b':')
        {
            continue;
        }
        let after_key = trim_ascii_start_bytes(after_key);
        let Some(after_colon) = after_key.strip_prefix(b":") else {
            continue;
        };
        let mut cursor = trim_ascii_start_bytes(after_colon);
        let mut out: Vec<u8> = Vec::new();
        let mut parsed_any_quote = false;

        while let Some(&quote) = cursor.first() {
            if quote != b'"' && quote != b'\'' {
                break;
            }
            parsed_any_quote = true;
            let mut i = 1usize;
            let mut closed = false;
            while i < cursor.len() {
                let b = cursor[i];
                if b == quote {
                    i += 1;
                    closed = true;
                    break;
                }
                if b == b'\\' {
                    i += 1;
                    if i >= cursor.len() {
                        break;
                    }
                    let esc = cursor[i];
                    match esc {
                        b'a' => {
                            out.push(0x07);
                            i += 1;
                        }
                        b'b' => {
                            out.push(0x08);
                            i += 1;
                        }
                        b'f' => {
                            out.push(0x0c);
                            i += 1;
                        }
                        b'n' => {
                            out.push(b'\n');
                            i += 1;
                        }
                        b'r' => {
                            out.push(b'\r');
                            i += 1;
                        }
                        b't' => {
                            out.push(b'\t');
                            i += 1;
                        }
                        b'v' => {
                            out.push(0x0b);
                            i += 1;
                        }
                        b'\\' | b'"' | b'\'' | b'?' => {
                            out.push(esc);
                            i += 1;
                        }
                        b'x' | b'X' => {
                            let mut val = 0u8;
                            let mut digits = 0usize;
                            while digits < 2 && i + 1 + digits < cursor.len() {
                                let d = cursor[i + 1 + digits];
                                if let Some(n) = (d as char).to_digit(16) {
                                    val = val * 16 + (n as u8);
                                    digits += 1;
                                } else {
                                    break;
                                }
                            }
                            if digits > 0 {
                                out.push(val);
                                i += 1 + digits;
                            } else {
                                out.push(esc);
                                i += 1;
                            }
                        }
                        b'u' | b'U' => {
                            let expected = if esc == b'u' { 4 } else { 8 };
                            if i + expected < cursor.len()
                                && let Ok(hex) =
                                    std::str::from_utf8(&cursor[i + 1..i + 1 + expected])
                                && let Ok(cp) = u32::from_str_radix(hex, 16)
                                && let Some(ch) = char::from_u32(cp)
                            {
                                let mut buf = [0u8; 4];
                                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                                i += 1 + expected;
                            } else {
                                out.push(esc);
                                i += 1;
                            }
                        }
                        b'0'..=b'7' => {
                            let mut val = 0u16;
                            let mut digits = 0usize;
                            while digits < 3 && i + digits < cursor.len() {
                                let d = cursor[i + digits];
                                if (b'0'..=b'7').contains(&d) {
                                    val = val * 8 + u16::from(d - b'0');
                                    digits += 1;
                                } else {
                                    break;
                                }
                            }
                            out.push((val & 0xff) as u8);
                            i += digits;
                        }
                        other => {
                            out.push(other);
                            i += 1;
                        }
                    }
                } else {
                    out.push(b);
                    i += 1;
                }
            }
            if !closed {
                break;
            }
            cursor = trim_ascii_start_bytes(&cursor[i..]);
        }

        if parsed_any_quote {
            let decoded = String::from_utf8_lossy(&out).replace(['\r', '\n'], " ");
            let trimmed = decoded.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn read_annotation_pbtxt_title(base_dir: &Path, session_id: &str) -> Option<(String, bool)> {
    if validate_session_id(session_id).is_err() {
        return None;
    }
    let path = base_dir
        .join("annotations")
        .join(format!("{session_id}.pbtxt"));
    let raw = fs::read(path).ok()?;
    let has_trailing_newline = raw.ends_with(b"\n");
    let title = parse_pbtxt_title(&raw)?;
    Some((title, has_trailing_newline))
}

/// Renames a conversation in `ratatui_session_titles.json`, `annotations/<id>.pbtxt`, and `conversation_summaries.db`.
pub fn rename_session_in_dir(base_dir: &Path, session_id: &str, new_title: &str) -> io::Result<()> {
    validate_session_id(session_id)?;
    let trimmed = new_title.trim();
    if trimmed.is_empty() {
        return Ok(());
    }

    let mut custom_titles = load_custom_session_titles_in_dir(base_dir);
    custom_titles.insert(session_id.to_string(), trimmed.to_string());
    save_custom_session_titles_in_dir(base_dir, &custom_titles)?;

    let mut created = load_created_sessions_in_dir(base_dir);
    if let Some(rec) = created.get_mut(session_id) {
        rec.title = trimmed.to_string();
        let _ = save_created_sessions_in_dir(base_dir, &created);
    }

    let annotations_dir = base_dir.join("annotations");
    fs::create_dir_all(&annotations_dir)?;
    let pbtxt_path = annotations_dir.join(format!("{session_id}.pbtxt"));
    atomic_write_bytes(&pbtxt_path, format_pbtxt_title(trimmed).as_bytes())?;

    let db_path = base_dir.join("conversation_summaries.db");
    if db_path.exists()
        && let Ok(conn) = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
    {
        let _ = conn.execute(
            "UPDATE conversation_summaries SET title = ?1 WHERE conversation_id = ?2",
            params![trimmed, session_id],
        );
    }
    Ok(())
}

/// Renames a conversation in `~/.gemini/antigravity-cli` across `ratatui_session_titles.json`, `.pbtxt`, and SQLite.
pub fn rename_session_in_storage(session_id: &str, new_title: &str) -> io::Result<()> {
    validate_session_id(session_id)?;
    let Some(base_dir) = antigravity_cli_dir() else {
        return Ok(());
    };
    rename_session_in_dir(&base_dir, session_id, new_title)
}

/// Migrates a custom title from a temporary placeholder session ID to the promoted real `agy` conversation ID.
pub fn migrate_custom_session_title_in_dir(
    base_dir: &Path,
    old_id: &str,
    new_id: &str,
    fallback_title: Option<&str>,
) -> Option<String> {
    if validate_session_id(old_id).is_err() || validate_session_id(new_id).is_err() {
        return None;
    }
    let mut custom_titles = load_custom_session_titles_in_dir(base_dir);
    if old_id == new_id {
        let resolved = custom_titles.get(new_id).cloned().or_else(|| {
            fallback_title
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })?;
        let _ = rename_session_in_dir(base_dir, new_id, &resolved);
        return Some(resolved);
    }

    let removed_old = custom_titles.remove(old_id);
    if removed_old.is_some() {
        let _ = save_custom_session_titles_in_dir(base_dir, &custom_titles);
    }
    let resolved = removed_old
        .or_else(|| read_annotation_pbtxt_title(base_dir, old_id).map(|(t, _)| t))
        .or_else(|| {
            fallback_title
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })?;
    let _ = rename_session_in_dir(base_dir, new_id, &resolved);
    Some(resolved)
}

pub fn migrate_custom_session_title_in_storage(
    old_id: &str,
    new_id: &str,
    fallback_title: Option<&str>,
) -> Option<String> {
    let base_dir = antigravity_cli_dir()?;
    migrate_custom_session_title_in_dir(&base_dir, old_id, new_id, fallback_title)
}

/// Permanently deletes a conversation in `base_dir` and records its ID in `deleted_conversations.txt`.
pub fn delete_session_in_dir(base_dir: &Path, session_id: &str) -> io::Result<()> {
    validate_session_id(session_id)?;

    let brain_dir = base_dir.join("brain").join(session_id);
    if brain_dir.is_dir() {
        let _ = fs::remove_dir_all(&brain_dir);
    }
    for rel_file in [
        base_dir
            .join("conversations")
            .join(format!("{session_id}.db")),
        base_dir.join("presence").join(format!("{session_id}.lock")),
        base_dir
            .join("annotations")
            .join(format!("{session_id}.pbtxt")),
    ] {
        if rel_file.is_file() {
            let _ = fs::remove_file(rel_file);
        }
    }

    let mut custom_titles = load_custom_session_titles_in_dir(base_dir);
    if custom_titles.remove(session_id).is_some() {
        let _ = save_custom_session_titles_in_dir(base_dir, &custom_titles);
    }
    let mut created = load_created_sessions_in_dir(base_dir);
    if created.remove(session_id).is_some() {
        let _ = save_created_sessions_in_dir(base_dir, &created);
    }

    let deleted_file = base_dir.join("deleted_conversations.txt");
    let mut deleted_set: BTreeSet<String> = load_deleted_conversation_ids_in_dir(base_dir)
        .into_iter()
        .collect();
    deleted_set.insert(session_id.to_string());
    let mut body = String::new();
    for id in deleted_set {
        body.push_str(&id);
        body.push('\n');
    }
    let _ = atomic_write_bytes(&deleted_file, body.as_bytes());

    let db_path = base_dir.join("conversation_summaries.db");
    if db_path.exists()
        && let Ok(conn) = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
    {
        let _ = conn.execute(
            "DELETE FROM conversation_summaries WHERE conversation_id = ?1",
            params![session_id],
        );
    }
    Ok(())
}

/// Permanently deletes a conversation and records its ID in `deleted_conversations.txt` (matching `agy-chats`).
pub fn delete_session_in_storage(session_id: &str) -> io::Result<()> {
    validate_session_id(session_id)?;
    let Some(base_dir) = antigravity_cli_dir() else {
        return Ok(());
    };
    delete_session_in_dir(&base_dir, session_id)
}

/// Checks whether `~/.gemini/antigravity-cli/conversations/<session_id>.db` already exists on disk.
/// Brand-new placeholder sessions created via `＋ 新增会话` do not have `.db` until the first message is sent.
pub fn has_real_conversation_db(session_id: &str) -> bool {
    if validate_session_id(session_id).is_err() {
        return false;
    }
    antigravity_cli_dir()
        .map(|d| {
            d.join("conversations")
                .join(format!("{session_id}.db"))
                .is_file()
        })
        .unwrap_or(false)
}

/// Returns `true` if `lock_path` currently has an active advisory `flock` held by another process.
pub fn is_lock_file_held(lock_path: &Path) -> bool {
    if !lock_path.is_file() {
        return false;
    }
    let Ok(file) = OpenOptions::new()
        .read(true)
        .write(true)
        .open(lock_path)
        .or_else(|_| File::open(lock_path))
    else {
        return false;
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(_)) => false,
    }
}

/// Checks whether `~/.gemini/antigravity-cli/presence/<session_id>.lock` is actively held by another `agy` process
/// (ignoring warm persistent workers managed by our own `PERSISTENT_AGY_POOL`).
pub fn is_session_locked_by_other_process(session_id: &str) -> bool {
    if validate_session_id(session_id).is_err() {
        return false;
    }
    if has_alive_persistent_agy_worker(session_id) {
        return false;
    }
    let Some(lock_path) =
        antigravity_cli_dir().map(|d| d.join("presence").join(format!("{session_id}.lock")))
    else {
        return false;
    };
    is_lock_file_held(&lock_path)
}

/// Cleans up a temporary `ratatui-anticli` placeholder session in `base_dir` once `agy` creates its real `conversation_id`.
pub fn remove_placeholder_session_in_dir(base_dir: &Path, placeholder_id: &str) {
    if validate_session_id(placeholder_id).is_err() {
        return;
    }
    let brain_dir = base_dir.join("brain").join(placeholder_id);
    if brain_dir.is_dir() {
        let _ = fs::remove_dir_all(brain_dir);
    }
    let pbtxt = base_dir
        .join("annotations")
        .join(format!("{placeholder_id}.pbtxt"));
    if pbtxt.is_file() {
        let _ = fs::remove_file(pbtxt);
    }
    let mut custom_titles = load_custom_session_titles_in_dir(base_dir);
    if custom_titles.remove(placeholder_id).is_some() {
        let _ = save_custom_session_titles_in_dir(base_dir, &custom_titles);
    }
    let mut created = load_created_sessions_in_dir(base_dir);
    if created.remove(placeholder_id).is_some() {
        let _ = save_created_sessions_in_dir(base_dir, &created);
    }
    let db_path = base_dir.join("conversation_summaries.db");
    if db_path.exists()
        && let Ok(conn) = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
    {
        let _ = conn.execute(
            "DELETE FROM conversation_summaries WHERE conversation_id = ?1 AND source = 'ratatui-anticli'",
            params![placeholder_id],
        );
    }
}

/// Cleans up a temporary `ratatui-anticli` placeholder session once `agy` creates its real `conversation_id`.
pub fn remove_placeholder_session_in_storage(placeholder_id: &str) {
    if validate_session_id(placeholder_id).is_err() {
        return;
    }
    let Some(base_dir) = antigravity_cli_dir() else {
        return;
    };
    remove_placeholder_session_in_dir(&base_dir, placeholder_id);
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

#[derive(Debug, Clone)]
pub struct AgyTurnOutcome {
    pub requested_session_id: String,
    pub real_conversation_id: Option<String>,
    pub response_text: Option<String>,
    pub error_message: Option<String>,
    pub custom_title: Option<String>,
    pub cancelled: bool,
}

#[derive(Debug, Clone)]
pub struct AgyTurnRequest {
    pub requested_session_id: String,
    pub workspace_dir: String,
    pub model_display: String,
    pub exec_mode: ExecutionMode,
    pub prompt: String,
    pub custom_title: Option<String>,
    pub orchestrator_settings_json: Option<String>,
}

const MAX_AGY_TRANSIENT_ATTEMPTS: usize = 5;
const AGY_RETRY_BACKOFF_MS: &[u64] = &[3000, 6000, 10000, 15000];
const MAX_PERSISTENT_AGY_WORKERS: usize = 4;
const PERSISTENT_WORKER_IDLE_TTL: Duration = Duration::from_secs(600);

pub(crate) const COMPACT_CHECKPOINT_DONE_REPLY: &str =
    "已完成**上下文压缩检查点**（/compact），历史上下文已精简归档。";

fn first_slash_command_lower(prompt: &str) -> Option<String> {
    let first_token = prompt.split_whitespace().next()?;
    first_token
        .starts_with('/')
        .then(|| first_token.to_ascii_lowercase())
}

/// Returns `true` when `prompt` invokes `/compact` (with or without optional arguments).
pub(crate) fn is_compact_slash_prompt(prompt: &str) -> bool {
    first_slash_command_lower(prompt).as_deref() == Some("/compact")
}

/// Returns the maximum transient network retry attempts permitted for `prompt`.
///
/// Non-chat system/management slash commands run at most once so transient EOF/TLS drops
/// never replay `/compact`, `/schedule`, or configuration commands repeatedly.
pub(crate) fn max_transient_attempts_for_prompt(prompt: &str) -> usize {
    if let Some(cmd_lower) = first_slash_command_lower(prompt)
        && matches!(
            cmd_lower.as_str(),
            "/compact"
                | "/schedule"
                | "/plugin"
                | "/permissions"
                | "/hooks"
                | "/agents"
                | "/skills"
                | "/credits"
                | "/changelog"
        )
    {
        return 1;
    }
    MAX_AGY_TRANSIENT_ATTEMPTS
}

pub type SharedChildHandle = Arc<Mutex<Child>>;
pub type TurnChildSlot = Arc<Mutex<Option<SharedChildHandle>>>;

pub fn resolve_agy_binary() -> PathBuf {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("agy");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let local_bin = home.join(".local").join("bin").join("agy");
        if local_bin.is_file() {
            return local_bin;
        }
    }
    PathBuf::from("agy")
}

/// Builds interactive `agy` CLI arguments to resume an existing conversation or start fresh in workspace.
pub fn build_session_cli_args(
    session_id: Option<&str>,
    has_real_conversation: bool,
) -> Vec<String> {
    if has_real_conversation && let Some(cid) = session_id.map(str::trim).filter(|s| !s.is_empty())
    {
        return vec!["--conversation".to_string(), cid.to_string()];
    }
    Vec::new()
}

/// Parses KDE's `~/.config/kdeglobals` `[General]` `TerminalApplication=` setting.
pub fn parse_kde_default_terminal(kdeglobals_content: &str) -> Option<String> {
    let mut in_general = false;
    for raw_line in kdeglobals_content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_general = line.eq_ignore_ascii_case("[General]");
            continue;
        }
        if in_general
            && let Some((key, val)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("TerminalApplication")
            && let Some(token) = val.split_whitespace().next()
        {
            return Some(token.to_string());
        }
    }
    None
}

/// Builds the exact executable + argument vector to launch `agy` inside a given terminal emulator.
pub fn default_terminal_command_spec(
    terminal_bin: &str,
    workspace: &str,
    agy_bin: &Path,
    agy_args: &[String],
) -> (String, Vec<String>) {
    let agy_str = agy_bin.to_string_lossy().into_owned();
    let base = Path::new(terminal_bin)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(terminal_bin)
        .to_ascii_lowercase();

    let mut args: Vec<String> = Vec::new();
    match base.as_str() {
        "konsole" => {
            if !workspace.is_empty() {
                args.push("--workdir".into());
                args.push(workspace.into());
            }
            args.push("-e".into());
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
        "alacritty" => {
            if !workspace.is_empty() {
                args.push("--working-directory".into());
                args.push(workspace.into());
            }
            args.push("-e".into());
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
        "kitty" => {
            if !workspace.is_empty() {
                args.push("--directory".into());
                args.push(workspace.into());
            }
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
        "wezterm" => {
            args.push("start".into());
            if !workspace.is_empty() {
                args.push("--cwd".into());
                args.push(workspace.into());
            }
            args.push("--".into());
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
        "gnome-terminal" => {
            if !workspace.is_empty() {
                args.push(format!("--working-directory={workspace}"));
            }
            args.push("--".into());
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
        "xfce4-terminal" => {
            if !workspace.is_empty() {
                args.push(format!("--working-directory={workspace}"));
            }
            args.push("-x".into());
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
        "xdg-terminal-exec" => {
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
        _ => {
            args.push("-e".into());
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
    }
    (terminal_bin.to_string(), args)
}

/// Launches an interactive `agy` CLI session inside the system default terminal emulator (detached).
pub fn launch_session_cli_in_default_terminal(
    workspace: &str,
    agy_bin: PathBuf,
    agy_args: Vec<String>,
) {
    let target_ws = workspace.to_string();
    std::thread::spawn(move || {
        let mut candidates: Vec<String> = Vec::new();
        let mut push_unique = |cand: String| {
            let trimmed = cand.trim().to_string();
            if !trimmed.is_empty() && !candidates.iter().any(|c| c == &trimmed) {
                candidates.push(trimmed);
            }
        };

        if let Ok(term_env) = std::env::var("TERMINAL")
            && let Some(tok) = term_env.split_whitespace().next()
        {
            push_unique(tok.to_string());
        }
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
            && let Ok(kde_raw) = fs::read_to_string(home.join(".config").join("kdeglobals"))
            && let Some(kde_term) = parse_kde_default_terminal(&kde_raw)
        {
            push_unique(kde_term);
        }
        for fallback in [
            "xdg-terminal-exec",
            "x-terminal-emulator",
            "konsole",
            "alacritty",
            "kitty",
            "wezterm",
            "gnome-terminal",
            "xfce4-terminal",
            "xterm",
        ] {
            push_unique(fallback.to_string());
        }

        for term_bin in candidates {
            let (bin, args) =
                default_terminal_command_spec(&term_bin, &target_ws, &agy_bin, &agy_args);
            let mut cmd = Command::new(&bin);
            cmd.args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if Path::new(&target_ws).is_dir() {
                cmd.current_dir(&target_ws);
            }
            if let Ok(mut child) = cmd.spawn() {
                let _ = child.wait();
                return;
            }
        }
    });
}

/// Extracts the latest authenticated `agy` account email from a CLI log snippet.
pub fn parse_logged_in_account_from_log(content: &str) -> Option<String> {
    let is_valid_email = |s: &str| -> bool {
        let s = s.trim();
        if s.len() < 5 || s.len() > 128 || s.chars().any(char::is_whitespace) {
            return false;
        }
        let Some((local, domain)) = s.split_once('@') else {
            return false;
        };
        !local.is_empty()
            && !domain.is_empty()
            && !domain.contains('@')
            && domain.contains('.')
            && !domain.starts_with('.')
            && !domain.ends_with('.')
    };

    for line in content.lines().rev() {
        if let Some(pos) = line.find("applyAuthResult:") {
            let rest = &line[pos + "applyAuthResult:".len()..];
            if let Some(epos) = rest.find("email=") {
                let tail = &rest[epos + "email=".len()..];
                let cand = tail
                    .split(|c: char| c == ',' || c.is_whitespace() || c == ')' || c == ']')
                    .next()
                    .unwrap_or("")
                    .trim();
                if is_valid_email(cand) {
                    return Some(cand.to_string());
                }
            }
        }
        if let Some(pos) = line.find("authenticated successfully as ") {
            let tail = &line[pos + "authenticated successfully as ".len()..];
            let cand = tail
                .split(|c: char| c == ',' || c.is_whitespace() || c == ')' || c == ']')
                .next()
                .unwrap_or("")
                .trim();
            if is_valid_email(cand) {
                return Some(cand.to_string());
            }
        }
    }
    None
}

fn read_log_tail_for_auth(path: &Path) -> Option<String> {
    use std::io::{Seek, SeekFrom};

    let meta = fs::metadata(path).ok()?;
    let len = meta.len();
    const MAX_BYTES: u64 = 256 * 1024;
    if len <= MAX_BYTES {
        return fs::read_to_string(path).ok();
    }
    let mut file = File::open(path).ok()?;
    let _ = file.seek(SeekFrom::Start(len - MAX_BYTES));
    let mut buf = Vec::with_capacity(MAX_BYTES as usize);
    file.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Detects the currently authenticated `agy` account email from `cli.log` / recent `log/cli-*.log`.
pub fn detect_logged_in_account_in_dir(cli_dir: &Path) -> Option<String> {
    let latest_link = cli_dir.join("cli.log");
    if let Some(text) = read_log_tail_for_auth(&latest_link)
        && let Some(email) = parse_logged_in_account_from_log(&text)
    {
        return Some(email);
    }

    let log_dir = cli_dir.join("log");
    let entries = fs::read_dir(&log_dir).ok()?;
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_str()?;
            if !name.starts_with("cli-") || !name.ends_with(".log") {
                return None;
            }
            let mtime = e
                .metadata()
                .ok()?
                .modified()
                .unwrap_or(SystemTime::UNIX_EPOCH);
            Some((mtime, p))
        })
        .collect();
    files.sort_by_key(|a| std::cmp::Reverse(a.0));

    for (_, path) in files.into_iter().take(12) {
        if let Some(text) = read_log_tail_for_auth(&path)
            && let Some(email) = parse_logged_in_account_from_log(&text)
        {
            return Some(email);
        }
    }
    None
}

pub fn detect_logged_in_account() -> Option<String> {
    antigravity_cli_dir().and_then(|dir| detect_logged_in_account_in_dir(&dir))
}

/// Executes `cmd` with null stdin and piped stdout/stderr, killing and reaping the child
/// (and its Unix process group) if it fails to finish within `timeout`.
pub(crate) fn run_command_output_with_timeout(
    cmd: &mut Command,
    timeout: Duration,
) -> io::Result<std::process::Output> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let mut child = spawn_with_etxtbsy_retry(cmd)?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(mut p) = stdout_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_handle = thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(mut p) = stderr_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    #[cfg(unix)]
                    {
                        unsafe extern "C" {
                            fn kill(pid: i32, sig: i32) -> i32;
                        }
                        let pid = child.id() as i32;
                        if pid > 0 {
                            // SAFETY: `child` was placed in its own process group (`pgid == pid`)
                            // via `CommandExt::process_group(0)`, so `-pid` targets only its group.
                            unsafe {
                                let _ = kill(-pid, 9);
                            }
                        }
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("外部命令执行超时（>{timeout:?}）"),
                    ));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(err);
            }
        }
    };

    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// Probes `agy --version` using `agy_bin` and extracts the trimmed semantic version token.
pub fn detect_agy_version_with_bin(agy_bin: &Path) -> Option<String> {
    let mut cmd = Command::new(agy_bin);
    cmd.arg("--version");
    let output = run_command_output_with_timeout(&mut cmd, Duration::from_secs(5)).ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = clean_cli_terminal_output(&String::from_utf8_lossy(&output.stdout));
    let stderr = clean_cli_terminal_output(&String::from_utf8_lossy(&output.stderr));
    let combined = if stdout.is_empty() { stderr } else { stdout };
    let first_line = combined.lines().next()?.trim();
    let mut rest = first_line;
    if let Some(after_agy) = rest
        .strip_prefix("agy")
        .or_else(|| rest.strip_prefix("AGY"))
        && after_agy.starts_with(char::is_whitespace)
    {
        rest = after_agy.trim_start();
    }
    let ver = rest
        .trim_start_matches(['v', 'V'])
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim();
    (!ver.is_empty()).then(|| ver.to_string())
}

/// Detects the installed `agy` CLI version via `agy --version`.
#[cfg(not(test))]
pub fn detect_agy_version() -> Option<String> {
    let agy_bin = resolve_agy_binary();
    detect_agy_version_with_bin(&agy_bin)
}

/// Queries `<agy_bin> --output-format json models` (note: global flag must precede `models`).
pub fn fetch_agy_models_with_bin(agy_bin: &Path) -> Result<Vec<DiscoveredAgyModel>, String> {
    let mut cmd = Command::new(agy_bin);
    cmd.args(["--output-format", "json", "models"]);
    let output = run_command_output_with_timeout(&mut cmd, Duration::from_secs(15))
        .map_err(|err| format!("无法执行 agy models：{err}"))?;

    let stdout_raw = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr_raw = String::from_utf8_lossy(&output.stderr).into_owned();
    let parsed = parse_agy_models_output(&stdout_raw);
    if !parsed.is_empty() {
        return Ok(parsed);
    }
    let parsed_err = parse_agy_models_output(&stderr_raw);
    if !parsed_err.is_empty() {
        return Ok(parsed_err);
    }
    let reason = clean_cli_terminal_output(&stderr_raw);
    let fallback = clean_cli_terminal_output(&stdout_raw);
    Err(if !reason.is_empty() {
        reason
    } else if !fallback.is_empty() {
        fallback
    } else {
        format!(
            "agy --output-format json models 未返回模型列表（退出码 {:?}）",
            output.status.code()
        )
    })
}

/// Fetches the live model list from `agy --output-format json models` and persists it to cache.
#[cfg(not(test))]
pub fn fetch_and_cache_agy_models() -> Result<Vec<DiscoveredAgyModel>, String> {
    let agy_bin = resolve_agy_binary();
    let models = fetch_agy_models_with_bin(&agy_bin)?;
    store_discovered_models_cache(&models);
    Ok(models)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgyUpdateOutcome {
    pub ok: bool,
    pub old_version: Option<String>,
    pub new_version: Option<String>,
    pub models_synced: usize,
    pub toast_text: String,
    pub detail_message: String,
}

fn run_agy_update_internal(agy_bin: &Path) -> (AgyUpdateOutcome, Vec<DiscoveredAgyModel>) {
    let old_version = detect_agy_version_with_bin(agy_bin);
    let mut update_cmd = Command::new(agy_bin);
    update_cmd.arg("update");
    let output = match run_command_output_with_timeout(&mut update_cmd, Duration::from_secs(120)) {
        Ok(out) => out,
        Err(err) => {
            let outcome = AgyUpdateOutcome {
                ok: false,
                old_version: old_version.clone(),
                new_version: old_version,
                models_synced: 0,
                toast_text: " ⚠ agy 更新失败：无法启动 agy 进程 ".into(),
                detail_message: format!("无法启动 `{}` 执行 `update`：{err}", agy_bin.display()),
            };
            return (outcome, Vec::new());
        }
    };

    let stdout_clean = clean_cli_terminal_output(&String::from_utf8_lossy(&output.stdout));
    let stderr_clean = clean_cli_terminal_output(&String::from_utf8_lossy(&output.stderr));
    let cli_notes = [stdout_clean.as_str(), stderr_clean.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");

    let new_version = detect_agy_version_with_bin(agy_bin).or_else(|| old_version.clone());

    if !output.status.success() {
        let ver_line = new_version
            .as_deref()
            .map(|v| format!("当前 `agy` 版本：`v{v}`\n"))
            .unwrap_or_default();
        let reason = if cli_notes.is_empty() {
            format!("进程退出码 `{:?}`", output.status.code())
        } else {
            cli_notes
        };
        let outcome = AgyUpdateOutcome {
            ok: false,
            old_version,
            new_version,
            models_synced: 0,
            toast_text: " ⚠ agy 更新失败，请查看对话区详情 ".into(),
            detail_message: format!("**`agy update` 执行失败**\n{ver_line}详情：\n{reason}"),
        };
        return (outcome, Vec::new());
    }

    let (models, models_err) = match fetch_agy_models_with_bin(agy_bin) {
        Ok(list) => (list, None),
        Err(err) => (Vec::new(), Some(err)),
    };
    let models_synced = models.len();

    let version_changed = matches!(
        (&old_version, &new_version),
        (Some(old_v), Some(new_v)) if old_v != new_v
    ) || (old_version.is_none() && new_version.is_some());

    let ver_summary = match (&old_version, &new_version) {
        (Some(old_v), Some(new_v)) if old_v != new_v => {
            format!("已从 `v{old_v}` 升级至 **`v{new_v}`**")
        }
        (_, Some(new_v)) => format!("已是最新版本 **`v{new_v}`**"),
        _ => "检查完成".to_string(),
    };

    let toast_text = match (version_changed, &new_version) {
        (true, Some(v)) => format!(" ✓ agy 已更新至 v{v}（同步 {models_synced} 款模型） "),
        (false, Some(v)) => format!(" ✓ agy 已是最新版本 v{v}（同步 {models_synced} 款模型） "),
        _ => format!(" ✓ agy 更新完成（同步 {models_synced} 款模型） "),
    };

    let mut detail_lines = vec![format!("**`agy CLI` 更新结果**：{ver_summary}")];
    if models_synced > 0 {
        detail_lines.push(format!("- 模型目录已动态同步：共 **{models_synced}** 个可用模型挡位（可在设置/顶部模型列表直接切换）"));
    } else if let Some(err) = models_err {
        detail_lines.push(format!("- 模型列表未能自动刷新（已保留缓存目录）：{err}"));
    }
    if !cli_notes.is_empty() {
        detail_lines.push(format!("- `agy update` 输出：\n```\n{cli_notes}\n```"));
    }

    let outcome = AgyUpdateOutcome {
        ok: true,
        old_version,
        new_version,
        models_synced,
        toast_text,
        detail_message: detail_lines.join("\n"),
    };
    (outcome, models)
}

/// Executes `<agy_bin> update`, re-detects the binary version, and fetches the updated model catalog.
#[cfg(test)]
pub fn run_agy_update_with_bin(agy_bin: &Path) -> AgyUpdateOutcome {
    run_agy_update_internal(agy_bin).0
}

/// Runs `agy update`, refreshes version & model catalog cache, and returns the structured outcome.
pub fn run_agy_update() -> AgyUpdateOutcome {
    let agy_bin = resolve_agy_binary();
    let (outcome, models) = run_agy_update_internal(&agy_bin);
    if !models.is_empty() {
        store_discovered_models_cache(&models);
    }
    outcome
}

/// Identifies transient proxy/TLS/SSE stream EOF or connection drops eligible for automatic retry.
pub(crate) fn is_transient_agy_network_error(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    let non_retryable = [
        "quota",
        "rate limit",
        "429",
        "unauthenticated",
        "not logged into",
        "permission denied",
        "invalid_argument",
        "invalid argument",
    ];
    if non_retryable.iter().any(|marker| lower.contains(marker)) {
        return false;
    }

    let transient_markers = [
        ": eof",
        "unexpected eof",
        "connection reset by peer",
        "connection reset",
        "connection refused",
        "tls handshake timeout",
        "timeout awaiting response headers",
        "stream idle timeout",
        "i/o timeout",
        "temporary failure",
        "network is unreachable",
        "http2: client connection lost",
        "server closed idle connection",
        "broken pipe",
        "interrupted before the response finished",
        "service is currently unavailable",
        "code 503",
        "502 bad gateway",
        "504 gateway timeout",
    ];
    if transient_markers
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return true;
    }
    if lower.trim().ends_with("eof") {
        return true;
    }
    lower.contains("context deadline exceeded")
        && (lower.contains("https://")
            || lower.contains("request failed")
            || lower.contains("stream idle timeout"))
}

fn sleep_cancellable(total: Duration, cancel_flag: &AtomicBool) -> bool {
    let mut elapsed = Duration::ZERO;
    let slice = Duration::from_millis(50);
    while elapsed < total {
        if cancel_flag.load(Ordering::Acquire) {
            return false;
        }
        let step = (total - elapsed).min(slice);
        thread::sleep(step);
        elapsed += step;
    }
    !cancel_flag.load(Ordering::Acquire)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeFileDialogOutcome {
    Selected(Vec<PathBuf>),
    Cancelled,
    Unavailable,
}

/// Formats an uploaded local file path as an `@` prompt reference token.
pub fn format_uploaded_file_token(path: &Path, workspace_dir: &str) -> String {
    let ws = Path::new(workspace_dir);
    let display = if !workspace_dir.is_empty()
        && let Ok(rel) = path.strip_prefix(ws)
        && !rel.as_os_str().is_empty()
    {
        rel.to_string_lossy().into_owned()
    } else {
        path.to_string_lossy().into_owned()
    };
    if display.chars().any(char::is_whitespace) {
        format!("@\"{display}\"")
    } else {
        format!("@{display}")
    }
}

/// Extracts parent directories of existing `@file` references outside `workspace_dir` for `agy --add-dir`.
pub fn extract_extra_add_dirs_from_prompt(prompt: &str, workspace_dir: &str) -> Vec<PathBuf> {
    let chars: Vec<char> = prompt.chars().collect();
    let ws_path = Path::new(workspace_dir);
    let home_dir = std::env::var_os("HOME").map(PathBuf::from);
    let mut extra_dirs: Vec<PathBuf> = Vec::new();
    let mut i = 0usize;

    while i < chars.len() {
        if chars[i] != '@' || (i > 0 && chars[i - 1].is_alphanumeric()) {
            i += 1;
            continue;
        }
        i += 1;
        if i >= chars.len() {
            break;
        }
        let raw_ref = if chars[i] == '"' {
            i += 1;
            let start = i;
            while i < chars.len() && chars[i] != '"' {
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            if i < chars.len() && chars[i] == '"' {
                i += 1;
            }
            s
        } else {
            let start = i;
            while i < chars.len() && !chars[i].is_whitespace() {
                i += 1;
            }
            chars[start..i].iter().collect()
        };

        if raw_ref.is_empty() {
            continue;
        }
        let resolved = if let Some(rest) = raw_ref.strip_prefix("~/") {
            match &home_dir {
                Some(h) => h.join(rest),
                None => PathBuf::from(&raw_ref),
            }
        } else {
            let p = Path::new(&raw_ref);
            if p.is_absolute() || workspace_dir.is_empty() {
                p.to_path_buf()
            } else {
                ws_path.join(p)
            }
        };

        if !resolved.exists() {
            continue;
        }
        let dir = if resolved.is_dir() {
            resolved
        } else {
            match resolved.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
                _ => continue,
            }
        };
        if (!workspace_dir.is_empty() && dir.starts_with(ws_path)) || extra_dirs.contains(&dir) {
            continue;
        }
        extra_dirs.push(dir);
    }

    extra_dirs
}

/// Opens the native desktop local file chooser (`kdialog` -> `zenity` -> GTK3 `FileChooserNative`).
pub fn pick_local_files_via_os_dialog(start_dir: &Path) -> NativeFileDialogOutcome {
    let dir_buf = if start_dir.is_dir() {
        start_dir.to_path_buf()
    } else {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from("."))
    };
    let dir_str = dir_buf.to_string_lossy().into_owned();
    let parse_lines = |bytes: &[u8]| -> NativeFileDialogOutcome {
        let paths: Vec<PathBuf> = String::from_utf8_lossy(bytes)
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect();
        if paths.is_empty() {
            NativeFileDialogOutcome::Cancelled
        } else {
            NativeFileDialogOutcome::Selected(paths)
        }
    };

    if let Ok(out) = Command::new("kdialog")
        .args([
            "--title",
            "选择要上传的本地文件",
            "--multiple",
            "--separate-output",
            "--getopenfilename",
            &dir_str,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        return if out.status.success() {
            parse_lines(&out.stdout)
        } else {
            NativeFileDialogOutcome::Cancelled
        };
    }

    let zenity_dir = format!("{}/", dir_str.trim_end_matches('/'));
    if let Ok(out) = Command::new("zenity")
        .args([
            "--file-selection",
            "--multiple",
            "--separator=\n",
            "--title=选择要上传的本地文件",
            "--filename",
            &zenity_dir,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        return if out.status.success() {
            parse_lines(&out.stdout)
        } else {
            NativeFileDialogOutcome::Cancelled
        };
    }

    const GTK_PICKER_PY: &str = r#"import sys, gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk
dlg = Gtk.FileChooserNative.new(
    "选择要上传的本地文件", None, Gtk.FileChooserAction.OPEN, "上传", "取消"
)
dlg.set_select_multiple(True)
if len(sys.argv) > 1 and sys.argv[1]:
    dlg.set_current_folder(sys.argv[1])
if dlg.run() == Gtk.ResponseType.ACCEPT:
    for f in dlg.get_filenames():
        print(f)
    sys.exit(0)
sys.exit(1)
"#;
    if let Ok(out) = Command::new("python3")
        .args(["-c", GTK_PICKER_PY, &dir_str])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        return if out.status.success() {
            parse_lines(&out.stdout)
        } else {
            NativeFileDialogOutcome::Cancelled
        };
    }

    NativeFileDialogOutcome::Unavailable
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StreamJsonEvent {
    Init {
        conversation_id: Option<String>,
    },
    StepDelta {
        conversation_id: Option<String>,
        text_delta: Option<String>,
    },
    ErrorNotice {
        message: String,
    },
    Result {
        conversation_id: Option<String>,
        status_ok: bool,
        response: Option<String>,
        error: Option<String>,
        finished_reason: Option<String>,
    },
}

pub(crate) fn encode_stream_json_user_prompt(prompt: &str) -> String {
    let payload = serde_json::json!({
        "event": "user",
        "message": {
            "role": "user",
            "content": prompt,
        }
    });
    format!("{payload}\n")
}

fn extract_cid_from_json(obj: &serde_json::Value) -> Option<String> {
    obj.get("conversation_id")
        .or_else(|| obj.get("session_id"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

pub(crate) fn extract_stream_error_text(v: &serde_json::Value) -> Option<String> {
    v.as_str()
        .or_else(|| v.get("message").and_then(|m| m.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn format_agy_command_fallback(cmd_val: &serde_json::Value) -> Option<String> {
    let name = cmd_val
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let data = cmd_val.get("data");
    match name {
        "compact" => return Some(COMPACT_CHECKPOINT_DONE_REPLY.to_string()),
        "agents" => {
            let count = data
                .and_then(|d| d.get("agents"))
                .and_then(|a| a.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            if count == 0 {
                return Some("当前未配置自定义子智能体（/agents 为空）。".to_string());
            }
        }
        "hooks" => {
            if let Some(d) = data
                && let Ok(pretty) = serde_json::to_string_pretty(d)
                && pretty == "{}"
            {
                return Some("当前未配置自定义生命周期 Hooks。".to_string());
            }
        }
        _ => {}
    }
    if let Some(d) = data
        && !d.is_null()
        && let Ok(pretty) = serde_json::to_string_pretty(d)
        && !pretty.is_empty()
    {
        return Some(format!("命令 `/{name}` 执行结果：\n```json\n{pretty}\n```"));
    }
    (!name.is_empty()).then(|| format!("命令 `/{name}` 已执行完成。"))
}

fn parse_stream_json_line(line: &str) -> Option<StreamJsonEvent> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val = serde_json::from_str::<serde_json::Value>(trimmed).ok()?;
    let event = val.get("event").and_then(|v| v.as_str())?;
    let top_cid = extract_cid_from_json(&val);

    match event {
        "init" => Some(StreamJsonEvent::Init {
            conversation_id: top_cid,
        }),
        "step_update" => {
            let su = val.get("step_update").unwrap_or(&val);
            let conversation_id = extract_cid_from_json(su).or(top_cid);
            let text_delta = su
                .get("text_delta")
                .or_else(|| su.get("textDelta"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            Some(StreamJsonEvent::StepDelta {
                conversation_id,
                text_delta,
            })
        }
        "error" => {
            let msg = val
                .get("error")
                .and_then(extract_stream_error_text)
                .or_else(|| val.get("message").and_then(extract_stream_error_text))
                .unwrap_or_default();
            (!msg.is_empty()).then_some(StreamJsonEvent::ErrorNotice { message: msg })
        }
        "result" => {
            let res = val.get("result").unwrap_or(&val);
            let conversation_id = extract_cid_from_json(res).or(top_cid).or_else(|| {
                res.get("transcript_path")
                    .and_then(|v| v.as_str())
                    .and_then(extract_uuid_from_transcript_path)
            });
            let response = res
                .get("response")
                .or_else(|| res.get("text"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| res.get("command").and_then(format_agy_command_fallback));
            let error = res
                .get("error")
                .and_then(extract_stream_error_text)
                .or_else(|| val.get("error").and_then(extract_stream_error_text));
            let finished_reason = res
                .get("finished_reason")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let status_str = res.get("status").and_then(|v| v.as_str()).unwrap_or("");
            let status_ok = (status_str.eq_ignore_ascii_case("OK")
                || status_str.eq_ignore_ascii_case("SUCCESS")
                || (status_str.is_empty() && error.is_none()))
                && error.is_none()
                && finished_reason.as_deref() != Some("error");
            Some(StreamJsonEvent::Result {
                conversation_id,
                status_ok,
                response,
                error,
                finished_reason,
            })
        }
        _ => None,
    }
}

enum WorkerStdoutMsg {
    Line(String),
    Eof,
}

struct PersistentAgyWorker {
    child: SharedChildHandle,
    stdin: Option<ChildStdin>,
    stdout_rx: Receiver<WorkerStdoutMsg>,
    stderr_lines: Arc<Mutex<VecDeque<String>>>,
    conversation_id: Option<String>,
    workspace_dir: String,
    allowed_dirs: HashSet<PathBuf>,
    model_slug: Option<String>,
    settings_override_json: Option<String>,
    exec_mode: ExecutionMode,
    last_used: Instant,
}

#[cfg(target_os = "linux")]
fn attach_linux_parent_death_signal(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;

    unsafe extern "C" {
        fn prctl(option: i32, arg2: usize, arg3: usize, arg4: usize, arg5: usize) -> i32;
        fn getppid() -> i32;
        fn raise(sig: i32) -> i32;
    }

    const PR_SET_PDEATHSIG: i32 = 1;
    const SIGTERM: i32 = 15;
    let expected_ppid = std::process::id() as i32;

    // SAFETY: Post-fork `pre_exec` invokes only async-signal-safe libc syscalls (`prctl`,
    // `getppid`, `raise`) with zero heap allocations or mutex operations.
    unsafe {
        cmd.pre_exec(move || {
            if prctl(PR_SET_PDEATHSIG, SIGTERM as usize, 0, 0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            if getppid() != expected_ppid {
                let _ = raise(SIGTERM);
            }
            Ok(())
        });
    }
}

#[cfg(not(target_os = "linux"))]
fn attach_linux_parent_death_signal(_cmd: &mut Command) {}

type SpawnJob = (Command, mpsc::SyncSender<io::Result<Child>>);
static PDEATHSIG_SPAWNER: OnceLock<Mutex<mpsc::Sender<SpawnJob>>> = OnceLock::new();

/// Spawns `cmd` from a single process-lifetime daemon thread with Linux `PR_SET_PDEATHSIG`.
///
/// Using an immortal spawner thread is critical on Linux because `PR_SET_PDEATHSIG` triggers when
/// the *spawning OS thread* exits (`man 2 prctl`): spawning warm `agy` workers directly from
/// short-lived per-turn worker threads would otherwise terminate them as soon as turn 1 finishes.
fn spawn_child_with_parent_death_sig(cmd: Command) -> io::Result<Child> {
    let spawner_mutex = PDEATHSIG_SPAWNER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<SpawnJob>();
        let _ = thread::Builder::new()
            .name("anticli-proc-spawner".into())
            .spawn(move || {
                while let Ok((mut job_cmd, reply_tx)) = rx.recv() {
                    attach_linux_parent_death_signal(&mut job_cmd);
                    let res = spawn_with_etxtbsy_retry(&mut job_cmd);
                    let _ = reply_tx.send(res);
                }
            });
        Mutex::new(tx)
    });

    let (reply_tx, reply_rx) = mpsc::sync_channel::<io::Result<Child>>(1);
    let send_ok = {
        let tx = spawner_mutex.lock().unwrap_or_else(|e| e.into_inner());
        tx.send((cmd, reply_tx))
    };
    match send_ok {
        Ok(()) => reply_rx
            .recv()
            .unwrap_or_else(|_| Err(io::Error::other("spawner thread disconnected"))),
        Err(mpsc::SendError((mut fallback_cmd, _))) => {
            attach_linux_parent_death_signal(&mut fallback_cmd);
            spawn_with_etxtbsy_retry(&mut fallback_cmd)
        }
    }
}

/// Spawns `cmd`, retrying briefly on Linux `ETXTBSY` (`os error 26`) caused by concurrent
/// `fork()` inheriting a freshly written executable's file descriptor in parallel threads.
fn spawn_with_etxtbsy_retry(cmd: &mut Command) -> io::Result<Child> {
    let mut attempts = 0;
    loop {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(err)
                if attempts < 6
                    && (err.kind() == io::ErrorKind::ExecutableFileBusy
                        || err.raw_os_error() == Some(26)) =>
            {
                attempts += 1;
                thread::sleep(Duration::from_millis(8 * attempts));
            }
            Err(err) => return Err(err),
        }
    }
}

impl PersistentAgyWorker {
    #[allow(clippy::too_many_arguments)]
    fn spawn(
        agy_bin: &Path,
        conversation_id: Option<&str>,
        ui_session_id: Option<&str>,
        workspace_dir: &str,
        extra_dirs: &[PathBuf],
        model_slug: Option<&str>,
        exec_mode: ExecutionMode,
        settings_override_json: Option<&str>,
    ) -> Result<Self, String> {
        let mut cmd = Command::new(agy_bin);
        let mut allowed_dirs = HashSet::new();
        if Path::new(workspace_dir).is_dir() {
            cmd.current_dir(workspace_dir);
            cmd.arg("--add-dir").arg(workspace_dir);
            allowed_dirs.insert(PathBuf::from(workspace_dir));
        }
        for extra_dir in extra_dirs {
            cmd.arg("--add-dir").arg(extra_dir);
            allowed_dirs.insert(extra_dir.clone());
        }
        if let Some(cid) = conversation_id {
            cmd.arg("--conversation").arg(cid);
        }
        if let Some(slug) = model_slug {
            cmd.arg("--model").arg(slug);
        }
        if let Some(settings_json) = settings_override_json {
            cmd.arg("--settings").arg(settings_json);
        }
        if let Some(ask_sock) = active_ask_sock() {
            cmd.env("RATATUI_ANTICLI_ASK_SOCK", ask_sock);
            if let Some(sid) = ui_session_id.filter(|s| !s.trim().is_empty()) {
                cmd.env("RATATUI_ANTICLI_SESSION_ID", sid);
            }
        }
        // Always pass --dangerously-skip-permissions (preventing headless `soft-denying tool confirmation`
        // aborts on attempt-1 EOF in Plan mode, while `--mode plan` preserves read-only behavior).
        cmd.arg("--dangerously-skip-permissions")
            .arg("--mode")
            .arg(exec_mode.as_agy_flag())
            .arg("--input-format")
            .arg("stream-json")
            .arg("--output-format")
            .arg("stream-json")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = spawn_child_with_parent_death_sig(cmd)
            .map_err(|err| format!("无法启动 `agy` 常驻命令行进程：{err}"))?;

        let stdin = child.stdin.take();
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let (stdout_tx, stdout_rx) = mpsc::channel();
        thread::spawn(move || {
            if let Some(pipe) = stdout_pipe {
                let reader = BufReader::new(pipe);
                for line in reader.lines().map_while(Result::ok) {
                    if stdout_tx.send(WorkerStdoutMsg::Line(line)).is_err() {
                        return;
                    }
                }
            }
            let _ = stdout_tx.send(WorkerStdoutMsg::Eof);
        });

        let stderr_lines = Arc::new(Mutex::new(VecDeque::new()));
        let stderr_buf = Arc::clone(&stderr_lines);
        thread::spawn(move || {
            if let Some(pipe) = stderr_pipe {
                let reader = BufReader::new(pipe);
                for line in reader.lines().map_while(Result::ok) {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let mut guard = stderr_buf.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.len() >= 64 {
                        guard.pop_front();
                    }
                    guard.push_back(trimmed.to_string());
                }
            }
        });

        Ok(Self {
            child: Arc::new(Mutex::new(child)),
            stdin,
            stdout_rx,
            stderr_lines,
            conversation_id: conversation_id.map(ToOwned::to_owned),
            workspace_dir: workspace_dir.to_string(),
            allowed_dirs,
            model_slug: model_slug.map(ToOwned::to_owned),
            settings_override_json: settings_override_json.map(ToOwned::to_owned),
            exec_mode,
            last_used: Instant::now(),
        })
    }

    fn is_alive(&self) -> bool {
        let mut guard = self.child.lock().unwrap_or_else(|e| e.into_inner());
        matches!(guard.try_wait(), Ok(None))
    }

    fn is_compatible(
        &self,
        workspace_dir: &str,
        extra_dirs: &[PathBuf],
        model_slug: Option<&str>,
        exec_mode: ExecutionMode,
        settings_override_json: Option<&str>,
    ) -> bool {
        self.workspace_dir == workspace_dir
            && self.model_slug.as_deref() == model_slug
            && self.settings_override_json.as_deref() == settings_override_json
            && self.exec_mode == exec_mode
            && extra_dirs.iter().all(|d| self.allowed_dirs.contains(d))
    }

    fn drain_stale_stdout_ok(&self) -> bool {
        while let Ok(msg) = self.stdout_rx.try_recv() {
            if matches!(msg, WorkerStdoutMsg::Eof) {
                return false;
            }
        }
        self.is_alive()
    }

    fn clear_stderr(&self) {
        let mut guard = self.stderr_lines.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
    }

    fn stderr_snapshot(&self) -> String {
        let guard = self.stderr_lines.lock().unwrap_or_else(|e| e.into_inner());
        guard.iter().cloned().collect::<Vec<_>>().join("\n")
    }

    fn shutdown(&mut self) -> Option<i32> {
        drop(self.stdin.take());
        let mut guard = self.child.lock().unwrap_or_else(|e| e.into_inner());
        for _ in 0..3 {
            match guard.try_wait() {
                Ok(Some(status)) => return status.code(),
                Ok(None) => thread::sleep(Duration::from_millis(15)),
                Err(_) => return None,
            }
        }
        let _ = guard.kill();
        guard.wait().ok().and_then(|st| st.code())
    }
}

impl Drop for PersistentAgyWorker {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

static PERSISTENT_AGY_POOL: OnceLock<Mutex<HashMap<String, PersistentAgyWorker>>> = OnceLock::new();

fn persistent_agy_pool() -> &'static Mutex<HashMap<String, PersistentAgyWorker>> {
    PERSISTENT_AGY_POOL.get_or_init(|| Mutex::new(HashMap::new()))
}

fn has_alive_persistent_agy_worker(session_id: &str) -> bool {
    let mut dead_worker = None;
    let alive = {
        let mut pool = persistent_agy_pool()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match pool.get(session_id) {
            Some(worker) if worker.is_alive() => true,
            Some(_) => {
                dead_worker = pool.remove(session_id);
                false
            }
            None => false,
        }
    };
    if let Some(mut w) = dead_worker {
        let _ = w.shutdown();
    }
    alive
}

fn take_compatible_persistent_worker(
    session_id: &str,
    workspace_dir: &str,
    extra_dirs: &[PathBuf],
    model_slug: Option<&str>,
    exec_mode: ExecutionMode,
    settings_override_json: Option<&str>,
) -> Option<PersistentAgyWorker> {
    let mut to_shutdown: Vec<PersistentAgyWorker> = Vec::new();
    let chosen = {
        let mut pool = persistent_agy_pool()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let stale_keys: Vec<String> = pool
            .iter()
            .filter_map(|(k, w)| {
                let expired = now.duration_since(w.last_used) >= PERSISTENT_WORKER_IDLE_TTL;
                (expired || !w.is_alive()).then(|| k.clone())
            })
            .collect();
        for key in stale_keys {
            if let Some(w) = pool.remove(&key) {
                to_shutdown.push(w);
            }
        }

        if let Some(worker) = pool.remove(session_id) {
            if worker.is_compatible(
                workspace_dir,
                extra_dirs,
                model_slug,
                exec_mode,
                settings_override_json,
            ) && worker.drain_stale_stdout_ok()
            {
                Some(worker)
            } else {
                to_shutdown.push(worker);
                None
            }
        } else {
            None
        }
    };

    for mut w in to_shutdown {
        let _ = w.shutdown();
    }
    chosen
}

fn return_persistent_worker(conv_id: String, mut worker: PersistentAgyWorker) {
    if conv_id.trim().is_empty() || !worker.is_alive() {
        let _ = worker.shutdown();
        return;
    }
    worker.conversation_id = Some(conv_id.clone());
    worker.last_used = Instant::now();

    let mut to_shutdown: Vec<PersistentAgyWorker> = Vec::new();
    {
        let mut pool = persistent_agy_pool()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = pool.remove(&conv_id) {
            to_shutdown.push(prev);
        }
        while pool.len() >= MAX_PERSISTENT_AGY_WORKERS {
            let Some(oldest_key) = pool
                .iter()
                .min_by_key(|(_, w)| w.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(evicted) = pool.remove(&oldest_key) {
                to_shutdown.push(evicted);
            }
        }
        pool.insert(conv_id, worker);
    }

    for mut w in to_shutdown {
        let _ = w.shutdown();
    }
}

fn alive_worker_ids_in_pool(
    pool_mutex: &Mutex<HashMap<String, PersistentAgyWorker>>,
) -> HashSet<String> {
    let mut to_shutdown: Vec<PersistentAgyWorker> = Vec::new();
    let alive_ids = {
        let mut pool = pool_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let dead_keys: Vec<String> = pool
            .iter()
            .filter(|(_, w)| !w.is_alive())
            .map(|(k, _)| k.clone())
            .collect();
        for k in dead_keys {
            if let Some(w) = pool.remove(&k) {
                to_shutdown.push(w);
            }
        }
        pool.keys().cloned().collect()
    };
    for mut w in to_shutdown {
        let _ = w.shutdown();
    }
    alive_ids
}

/// Returns the set of session IDs currently holding an alive idle worker in `PERSISTENT_AGY_POOL`,
/// reaping any exited zombie entries outside the pool lock.
pub fn alive_persistent_agy_worker_ids() -> HashSet<String> {
    alive_worker_ids_in_pool(persistent_agy_pool())
}

fn reap_expired_workers_in_pool(
    pool_mutex: &Mutex<HashMap<String, PersistentAgyWorker>>,
    ttl: Duration,
) -> Vec<String> {
    let mut to_shutdown: Vec<PersistentAgyWorker> = Vec::new();
    let mut reaped_ids: Vec<String> = Vec::new();
    {
        let mut pool = pool_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let stale_keys: Vec<String> = pool
            .iter()
            .filter(|(_, w)| now.duration_since(w.last_used) >= ttl || !w.is_alive())
            .map(|(k, _)| k.clone())
            .collect();
        for k in stale_keys {
            if let Some(w) = pool.remove(&k) {
                reaped_ids.push(k);
                to_shutdown.push(w);
            }
        }
    }
    for mut w in to_shutdown {
        let _ = w.shutdown();
    }
    reaped_ids
}

/// Actively reaps idle persistent `agy` workers whose `last_used` exceeded `PERSISTENT_WORKER_IDLE_TTL` (600s)
/// or whose child process already exited, shutting them down outside the pool mutex.
pub fn reap_expired_persistent_agy_workers() -> Vec<String> {
    reap_expired_workers_in_pool(persistent_agy_pool(), PERSISTENT_WORKER_IDLE_TTL)
}

/// Evicts and terminates any idle persistent `agy` daemon cached for `session_id`.
pub fn evict_persistent_agy_worker(session_id: &str) {
    let removed = {
        let mut pool = persistent_agy_pool()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pool.remove(session_id)
    };
    if let Some(mut w) = removed {
        let _ = w.shutdown();
    }
}

const BTW_INTERNAL_WORKSPACE: &str = "/tmp/ratatui-anticli-btw";
const COMPANION_AGENT_NAME: &str = "progress-companion";

/// Shuts down all warm persistent `agy` daemons (invoked cleanly before process exit).
pub fn shutdown_all_persistent_agy_workers() {
    let drained: Vec<PersistentAgyWorker> = {
        let mut pool = persistent_agy_pool()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pool.drain().map(|(_, w)| w).collect()
    };
    for mut w in drained {
        let _ = w.shutdown();
    }
}

enum SingleAgyAttempt {
    Cancelled,
    ProcessError(String),
    Completed {
        status_ok: bool,
        parsed_conv_id: Option<String>,
        parsed_response: Option<String>,
        raw_err: String,
    },
}

enum WorkerTurnExec {
    Cancelled,
    StaleWarmPipe,
    WriteError(String),
    Finished {
        status_ok: bool,
        parsed_conv_id: Option<String>,
        parsed_response: Option<String>,
        raw_err: String,
    },
}

fn execute_turn_on_worker(
    worker: &mut PersistentAgyWorker,
    was_reused_warm: bool,
    prompt: &str,
    cancel_flag: &AtomicBool,
    child_slot: &TurnChildSlot,
) -> WorkerTurnExec {
    if cancel_flag.load(Ordering::Acquire) {
        return WorkerTurnExec::Cancelled;
    }

    worker.clear_stderr();
    {
        let mut guard = child_slot.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(Arc::clone(&worker.child));
    }

    let payload = encode_stream_json_user_prompt(prompt);
    let write_res = match worker.stdin.as_mut() {
        Some(stdin) => stdin
            .write_all(payload.as_bytes())
            .and_then(|()| stdin.flush()),
        None => Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "persistent agy stdin closed",
        )),
    };
    if let Err(err) = write_res {
        *child_slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if cancel_flag.load(Ordering::Acquire) {
            return WorkerTurnExec::Cancelled;
        }
        if was_reused_warm {
            return WorkerTurnExec::StaleWarmPipe;
        }
        return WorkerTurnExec::WriteError(format!("向 `agy` 常驻管道写入请求失败：{err}"));
    }

    struct StreamJsonResultPayload {
        status_ok: bool,
        response: Option<String>,
        error: Option<String>,
        finished_reason: Option<String>,
    }

    let mut parsed_conv_id = worker.conversation_id.clone();
    let mut streamed_text = String::new();
    let mut last_error_notice: Option<String> = None;
    let mut result_event: Option<StreamJsonResultPayload> = None;

    loop {
        if cancel_flag.load(Ordering::Acquire) {
            *child_slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return WorkerTurnExec::Cancelled;
        }

        match worker.stdout_rx.recv_timeout(Duration::from_millis(40)) {
            Ok(WorkerStdoutMsg::Line(line)) => {
                if let Some(ev) = parse_stream_json_line(&line) {
                    match ev {
                        StreamJsonEvent::Init { conversation_id } => {
                            if let Some(cid) = conversation_id {
                                parsed_conv_id = Some(cid);
                            }
                        }
                        StreamJsonEvent::StepDelta {
                            conversation_id,
                            text_delta,
                        } => {
                            if let Some(cid) = conversation_id {
                                parsed_conv_id = Some(cid);
                            }
                            if let Some(delta) = text_delta {
                                streamed_text.push_str(&delta);
                            }
                        }
                        StreamJsonEvent::ErrorNotice { message } => {
                            last_error_notice = Some(message);
                        }
                        StreamJsonEvent::Result {
                            conversation_id,
                            status_ok,
                            response,
                            error,
                            finished_reason,
                        } => {
                            if let Some(cid) = conversation_id {
                                parsed_conv_id = Some(cid);
                            }
                            result_event = Some(StreamJsonResultPayload {
                                status_ok,
                                response,
                                error,
                                finished_reason,
                            });
                            break;
                        }
                    }
                }
            }
            Ok(WorkerStdoutMsg::Eof) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }

    *child_slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if cancel_flag.load(Ordering::Acquire) {
        return WorkerTurnExec::Cancelled;
    }

    match result_event {
        None => {
            if was_reused_warm && streamed_text.is_empty() && last_error_notice.is_none() {
                return WorkerTurnExec::StaleWarmPipe;
            }
            let exit_code = worker.shutdown();
            let stderr_str = worker.stderr_snapshot();
            let raw_err = last_error_notice
                .or_else(|| (!stderr_str.is_empty()).then_some(stderr_str))
                .unwrap_or_else(|| format!("agy 常驻流提前结束，退出码 {exit_code:?}"));
            WorkerTurnExec::Finished {
                status_ok: false,
                parsed_conv_id,
                parsed_response: (!streamed_text.trim().is_empty()).then_some(streamed_text),
                raw_err,
            }
        }
        Some(res) => {
            let final_resp = res
                .response
                .or_else(|| (!streamed_text.trim().is_empty()).then_some(streamed_text));
            let stderr_str = if res.status_ok {
                String::new()
            } else {
                worker.stderr_snapshot()
            };
            let raw_err = res
                .error
                .or(last_error_notice)
                .or_else(|| (!stderr_str.is_empty()).then_some(stderr_str))
                .or_else(|| {
                    res.finished_reason
                        .map(|fr| format!("agy stream-json 以 finished_reason={fr} 结束"))
                })
                .unwrap_or_else(|| "agy stream-json 未返回成功状态".to_string());
            WorkerTurnExec::Finished {
                status_ok: res.status_ok,
                parsed_conv_id,
                parsed_response: final_resp,
                raw_err,
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_agy_turn_once(
    agy_bin: &Path,
    session_id: &str,
    resume_existing: bool,
    workspace_dir: &str,
    extra_dirs: &[PathBuf],
    model_slug: Option<&str>,
    exec_mode: ExecutionMode,
    settings_override_json: Option<&str>,
    prompt: &str,
    cancel_flag: &AtomicBool,
    child_slot: &TurnChildSlot,
) -> (SingleAgyAttempt, Option<PersistentAgyWorker>) {
    if cancel_flag.load(Ordering::Acquire) {
        return (SingleAgyAttempt::Cancelled, None);
    }

    if let Some(mut warm_worker) = take_compatible_persistent_worker(
        session_id,
        workspace_dir,
        extra_dirs,
        model_slug,
        exec_mode,
        settings_override_json,
    ) {
        match execute_turn_on_worker(&mut warm_worker, true, prompt, cancel_flag, child_slot) {
            WorkerTurnExec::Cancelled => {
                let _ = warm_worker.shutdown();
                return (SingleAgyAttempt::Cancelled, None);
            }
            WorkerTurnExec::StaleWarmPipe => {
                let _ = warm_worker.shutdown();
            }
            WorkerTurnExec::WriteError(msg) => {
                let _ = warm_worker.shutdown();
                return (SingleAgyAttempt::ProcessError(msg), None);
            }
            WorkerTurnExec::Finished {
                status_ok,
                parsed_conv_id,
                parsed_response,
                raw_err,
            } => {
                let kept_worker = if status_ok {
                    Some(warm_worker)
                } else {
                    let _ = warm_worker.shutdown();
                    None
                };
                return (
                    SingleAgyAttempt::Completed {
                        status_ok,
                        parsed_conv_id,
                        parsed_response,
                        raw_err,
                    },
                    kept_worker,
                );
            }
        }
    }

    let conv_arg = resume_existing.then_some(session_id);
    let mut fresh_worker = match PersistentAgyWorker::spawn(
        agy_bin,
        conv_arg,
        Some(session_id),
        workspace_dir,
        extra_dirs,
        model_slug,
        exec_mode,
        settings_override_json,
    ) {
        Ok(w) => w,
        Err(msg) => return (SingleAgyAttempt::ProcessError(msg), None),
    };

    match execute_turn_on_worker(&mut fresh_worker, false, prompt, cancel_flag, child_slot) {
        WorkerTurnExec::Cancelled => {
            let _ = fresh_worker.shutdown();
            (SingleAgyAttempt::Cancelled, None)
        }
        WorkerTurnExec::StaleWarmPipe => {
            let _ = fresh_worker.shutdown();
            (
                SingleAgyAttempt::ProcessError("`agy` 常驻管道意外关闭".to_string()),
                None,
            )
        }
        WorkerTurnExec::WriteError(msg) => {
            let _ = fresh_worker.shutdown();
            (SingleAgyAttempt::ProcessError(msg), None)
        }
        WorkerTurnExec::Finished {
            status_ok,
            parsed_conv_id,
            parsed_response,
            raw_err,
        } => {
            let kept_worker = if status_ok {
                Some(fresh_worker)
            } else {
                let _ = fresh_worker.shutdown();
                None
            };
            (
                SingleAgyAttempt::Completed {
                    status_ok,
                    parsed_conv_id,
                    parsed_response,
                    raw_err,
                },
                kept_worker,
            )
        }
    }
}

/// Runs a live conversation turn through a pooled persistent `agy --input-format stream-json --output-format stream-json`
/// worker, supporting cancellation and automatic exponential retry when the proxy/upstream SSE stream drops.
pub fn run_agy_turn_cancellable(
    req: AgyTurnRequest,
    cancel_flag: Arc<AtomicBool>,
    child_slot: TurnChildSlot,
) -> AgyTurnOutcome {
    let agy_bin = resolve_agy_binary();
    run_agy_turn_cancellable_with_options(
        req,
        &agy_bin,
        AGY_RETRY_BACKOFF_MS,
        true,
        cancel_flag,
        child_slot,
    )
}

pub(crate) fn run_agy_turn_cancellable_with_options(
    req: AgyTurnRequest,
    agy_bin: &Path,
    retry_backoff_ms: &[u64],
    allow_db_lookup: bool,
    cancel_flag: Arc<AtomicBool>,
    child_slot: TurnChildSlot,
) -> AgyTurnOutcome {
    let cli_dir = allow_db_lookup.then(antigravity_cli_dir).flatten();
    run_agy_turn_cancellable_in_dir(
        req,
        agy_bin,
        retry_backoff_ms,
        allow_db_lookup,
        cli_dir.as_deref(),
        cancel_flag,
        child_slot,
    )
}

fn run_agy_turn_cancellable_in_dir(
    req: AgyTurnRequest,
    agy_bin: &Path,
    retry_backoff_ms: &[u64],
    allow_db_lookup: bool,
    transcript_base_dir: Option<&Path>,
    cancel_flag: Arc<AtomicBool>,
    child_slot: TurnChildSlot,
) -> AgyTurnOutcome {
    let AgyTurnRequest {
        requested_session_id,
        workspace_dir,
        model_display,
        exec_mode,
        prompt,
        custom_title,
        orchestrator_settings_json,
    } = req;

    let initial_resume = allow_db_lookup && has_real_conversation_db(&requested_session_id);
    let mut current_session_id = requested_session_id.clone();
    let extra_dirs = extract_extra_add_dirs_from_prompt(&prompt, &workspace_dir);
    let model_slug = model_display_to_agy_slug(&model_display);
    let max_attempts = max_transient_attempts_for_prompt(&prompt);

    for attempt in 1..=max_attempts {
        let baseline_lines = transcript_base_dir.map_or(0, |dir| {
            transcript_line_count_in_dir(dir, &current_session_id)
        });
        let resume_existing = initial_resume
            || current_session_id != requested_session_id
            || (allow_db_lookup && has_real_conversation_db(&current_session_id));

        let (attempt_res, kept_worker) = run_agy_turn_once(
            agy_bin,
            &current_session_id,
            resume_existing,
            &workspace_dir,
            &extra_dirs,
            model_slug.as_deref(),
            exec_mode,
            orchestrator_settings_json.as_deref(),
            &prompt,
            &cancel_flag,
            &child_slot,
        );

        match attempt_res {
            SingleAgyAttempt::Cancelled => {
                if let Some(mut w) = kept_worker {
                    let _ = w.shutdown();
                }
                return AgyTurnOutcome {
                    requested_session_id,
                    real_conversation_id: None,
                    response_text: None,
                    error_message: None,
                    custom_title,
                    cancelled: true,
                };
            }
            SingleAgyAttempt::ProcessError(msg) => {
                if let Some(mut w) = kept_worker {
                    let _ = w.shutdown();
                }
                let real_conversation_id =
                    (current_session_id != requested_session_id).then_some(current_session_id);
                return AgyTurnOutcome {
                    requested_session_id,
                    real_conversation_id,
                    response_text: None,
                    error_message: Some(msg),
                    custom_title,
                    cancelled: false,
                };
            }
            SingleAgyAttempt::Completed {
                status_ok,
                parsed_conv_id,
                parsed_response,
                raw_err,
            } => {
                if let Some(cid) = parsed_conv_id {
                    current_session_id = cid;
                }

                let final_conv_id = if current_session_id != requested_session_id {
                    Some(current_session_id.clone())
                } else if allow_db_lookup && !initial_resume {
                    lookup_latest_real_session_id_for_workspace(&workspace_dir)
                } else {
                    None
                };

                let resolved_conv_id = final_conv_id.as_deref().unwrap_or(&current_session_id);

                if status_ok {
                    let pool_key = final_conv_id
                        .clone()
                        .unwrap_or_else(|| current_session_id.clone());
                    if let Some(mut worker) = kept_worker {
                        if cancel_flag.load(Ordering::Acquire) {
                            let _ = worker.shutdown();
                            return AgyTurnOutcome {
                                requested_session_id,
                                real_conversation_id: None,
                                response_text: None,
                                error_message: None,
                                custom_title,
                                cancelled: true,
                            };
                        }
                        return_persistent_worker(pool_key, worker);
                    }
                    let response_text = parsed_response.or_else(|| {
                        transcript_base_dir.and_then(|base_dir| {
                            find_completed_planner_reply_since_in_dir(
                                base_dir,
                                resolved_conv_id,
                                baseline_lines,
                                &prompt,
                            )
                        })
                    });
                    return AgyTurnOutcome {
                        requested_session_id,
                        real_conversation_id: final_conv_id,
                        response_text,
                        error_message: None,
                        custom_title,
                        cancelled: false,
                    };
                }

                if let Some(mut w) = kept_worker {
                    let _ = w.shutdown();
                }

                if let Some(base_dir) = transcript_base_dir
                    && let Some(completed_reply) = find_completed_planner_reply_since_in_dir(
                        base_dir,
                        resolved_conv_id,
                        baseline_lines,
                        &prompt,
                    )
                {
                    return AgyTurnOutcome {
                        requested_session_id,
                        real_conversation_id: final_conv_id,
                        response_text: parsed_response.or(Some(completed_reply)),
                        error_message: None,
                        custom_title,
                        cancelled: false,
                    };
                }

                if attempt < max_attempts && is_transient_agy_network_error(&raw_err) {
                    let backoff_ms = retry_backoff_ms
                        .get(attempt - 1)
                        .copied()
                        .or_else(|| retry_backoff_ms.last().copied())
                        .unwrap_or(1500);
                    let backoff = Duration::from_millis(backoff_ms);
                    if !sleep_cancellable(backoff, &cancel_flag) {
                        return AgyTurnOutcome {
                            requested_session_id,
                            real_conversation_id: None,
                            response_text: None,
                            error_message: None,
                            custom_title,
                            cancelled: true,
                        };
                    }
                    continue;
                }

                let friendly = humanize_agy_error_with_attempts(&raw_err, attempt);
                return AgyTurnOutcome {
                    requested_session_id,
                    real_conversation_id: final_conv_id,
                    response_text: None,
                    error_message: Some(friendly),
                    custom_title,
                    cancelled: false,
                };
            }
        }
    }

    unreachable!("MAX_AGY_TRANSIENT_ATTEMPTS loop always returns")
}

fn extract_uuid_from_transcript_path(path_str: &str) -> Option<String> {
    let marker = "/brain/";
    let after = &path_str[path_str.find(marker)? + marker.len()..];
    let uuid = after.split('/').next()?;
    (uuid.len() >= 8).then(|| uuid.to_string())
}

fn lookup_latest_real_session_id_for_workspace(workspace: &str) -> Option<String> {
    let db_path = default_db_path()?;
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let ws_json = encode_workspace_uris_json(workspace);
    conn.query_row(
        "SELECT conversation_id FROM conversation_summaries
         WHERE workspace_uris = ?1 AND (source IS NULL OR source != 'ratatui-anticli')
         ORDER BY last_modified_time DESC LIMIT 1",
        params![ws_json],
        |row| row.get::<_, String>(0),
    )
    .ok()
}

pub(crate) fn humanize_agy_error_with_attempts(raw: &str, attempts: usize) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("lock")
        || lower.contains("already open")
        || lower.contains("in use")
        || lower.contains("presence")
    {
        return format!(
            "该会话当前正在另一个终端的 `agy` 窗口中打开运行（会话锁占用中）。\n\
             你可以切换到左侧其他会话发消息、右键工作区选择「新增会话」，或先退出占用该会话的另一个 `agy` 窗口。\n\n\
             底层信息：`{}`",
            raw.lines().next().unwrap_or(raw)
        );
    }
    if is_transient_agy_network_error(raw) {
        let summary = if attempts <= 1 {
            "网络流式请求被本地代理或远端连接中断（执行 1 次时遇到 EOF / 连接断开，系统指令未自动重发以避免重复执行）。".to_string()
        } else {
            format!(
                "网络流式请求被本地代理或远端连接中断（已自动尝试 {attempts} 次，仍遇到 EOF / 连接断开）。"
            )
        };
        return format!(
            "{summary}\n\
             常见原因与解决方式：\n\
             1. 本地代理（如 127.0.0.1:10808 的 v2rayN / Xray / Clash）节点抖动或长连接断开，可重新发送或切换更稳定的节点；\n\
             2. 若当前会话历史步数过多（数千步的大上下文上传更容易触发代理超时断开），可右键左侧工作区选择「新增会话」后再提问。\n\n\
             底层信息：`{}`",
            raw.lines().next().unwrap_or(raw)
        );
    }
    format!("调用 `agy` 失败：\n```\n{raw}\n```")
}

fn validate_session_id(session_id: &str) -> io::Result<()> {
    if session_id.trim().is_empty()
        || session_id.contains('/')
        || session_id.contains('\\')
        || session_id.contains("..")
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "非法的会话 ID"));
    }
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct StatuslineSnapshot {
    pub quota: QuotaInfo,
    pub conversation_id: Option<String>,
    pub total_output_tokens: Option<u64>,
    pub stamp: Option<TranscriptStamp>,
}

const STATUSLINE_JSON_PATH: &str = "/tmp/antigravity_statusline_stdin.json";

fn quota_cache_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|d| d.join("ratatui_quota_cache.json"))
}

pub fn check_statusline_stamp() -> Option<TranscriptStamp> {
    let cache = quota_cache_path();
    check_statusline_stamp_from_paths(Path::new(STATUSLINE_JSON_PATH), cache.as_deref())
}

pub(crate) fn check_statusline_stamp_from_paths(
    statusline_path: &Path,
    cache_path: Option<&Path>,
) -> Option<TranscriptStamp> {
    let m_tmp = fs::metadata(statusline_path)
        .ok()
        .and_then(|m| m.modified().ok().map(|t| (m.len(), t)));
    let m_cache = cache_path
        .and_then(|p| fs::metadata(p).ok())
        .and_then(|m| m.modified().ok().map(|t| (m.len(), t)));
    match (m_tmp, m_cache) {
        (Some((l1, t1)), Some((l2, t2))) => {
            Some((l1.wrapping_mul(1_000_003).wrapping_add(l2), t1.max(t2)))
        }
        (Some(s), None) | (None, Some(s)) => Some(s),
        (None, None) => None,
    }
}

#[cfg(test)]
pub fn parse_quota_from_json_str(raw: &str) -> QuotaInfo {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return QuotaInfo::default();
    };
    parse_quota_from_value(&val)
}

fn parse_quota_bucket(obj: &serde_json::Map<String, serde_json::Value>) -> QuotaBucket {
    QuotaBucket {
        remaining_fraction: obj.get("remaining_fraction").and_then(|v| v.as_f64()),
        reset_in_seconds: obj.get("reset_in_seconds").and_then(|v| v.as_i64()),
        reset_epoch_secs: obj
            .get("reset_epoch_secs")
            .and_then(|v| v.as_i64())
            .or_else(|| {
                obj.get("reset_time")
                    .and_then(|v| v.as_str())
                    .and_then(parse_iso8601_to_epoch)
            }),
    }
}

fn parse_quota_from_value(val: &serde_json::Value) -> QuotaInfo {
    if let Some(q) = val.get("quota").and_then(|v| v.as_object()) {
        let parse_named_bucket = |keys: &[&str]| -> Option<QuotaBucket> {
            for key in keys {
                if let Some(obj) = q.get(*key).and_then(|v| v.as_object()) {
                    return Some(parse_quota_bucket(obj));
                }
            }
            None
        };
        let info = QuotaInfo {
            gemini_5h: parse_named_bucket(&["gemini-5h", "5h"]),
            gemini_weekly: parse_named_bucket(&["gemini-weekly", "weekly"]),
            third_party_5h: parse_named_bucket(&["3p-5h", "claude-5h"]),
            third_party_weekly: parse_named_bucket(&["3p-weekly", "claude-weekly"]),
        };
        if info.has_any_bucket() {
            return info;
        }
    }

    let mut info = QuotaInfo::default();
    if let Some(groups) = val
        .get("command")
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("groups"))
        .or_else(|| val.get("groups"))
        .and_then(|g| g.as_array())
    {
        for group in groups {
            let group_is_gemini = group
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase()
                .contains("gemini");
            let Some(buckets) = group.get("buckets").and_then(|v| v.as_array()) else {
                continue;
            };
            for bucket_val in buckets {
                let Some(obj) = bucket_val.as_object() else {
                    continue;
                };
                let bucket = parse_quota_bucket(obj);
                let id = obj.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let window = obj.get("window").and_then(|v| v.as_str()).unwrap_or("");
                match (id, window) {
                    ("gemini-5h", _) => info.gemini_5h = Some(bucket),
                    ("gemini-weekly", _) => info.gemini_weekly = Some(bucket),
                    ("3p-5h" | "claude-5h", _) => info.third_party_5h = Some(bucket),
                    ("3p-weekly" | "claude-weekly", _) => info.third_party_weekly = Some(bucket),
                    (_, "5h") if group_is_gemini => info.gemini_5h = Some(bucket),
                    (_, "weekly") if group_is_gemini => info.gemini_weekly = Some(bucket),
                    (_, "5h") => info.third_party_5h = Some(bucket),
                    (_, "weekly") => info.third_party_weekly = Some(bucket),
                    _ => {}
                }
            }
        }
    }
    info
}

fn bucket_to_json(b: &QuotaBucket) -> serde_json::Value {
    serde_json::json!({
        "remaining_fraction": b.remaining_fraction,
        "reset_in_seconds": b.reset_in_seconds,
        "reset_epoch_secs": b.reset_epoch_secs,
    })
}

fn write_quota_cache_atomic(cache_path: &Path, quota: &QuotaInfo) -> io::Result<()> {
    if let Some(parent) = cache_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut quota_map = serde_json::Map::new();
    for (key, bucket_opt) in [
        ("gemini-5h", &quota.gemini_5h),
        ("gemini-weekly", &quota.gemini_weekly),
        ("3p-5h", &quota.third_party_5h),
        ("3p-weekly", &quota.third_party_weekly),
    ] {
        if let Some(bucket) = bucket_opt {
            quota_map.insert(key.to_string(), bucket_to_json(bucket));
        }
    }
    let payload = serde_json::json!({
        "updated_at_epoch": now_secs,
        "quota": serde_json::Value::Object(quota_map),
    });
    save_json_atomic(cache_path, &payload)
}

fn read_quota_file(path: &Path) -> Option<(Option<SystemTime>, serde_json::Value, QuotaInfo)> {
    let mtime = fs::metadata(path).ok().and_then(|m| m.modified().ok());
    let raw = fs::read_to_string(path).ok()?;
    let val = serde_json::from_str::<serde_json::Value>(&raw).ok()?;
    let quota = parse_quota_from_value(&val);
    Some((mtime, val, quota))
}

pub fn load_statusline_snapshot() -> StatuslineSnapshot {
    let cache = quota_cache_path();
    load_statusline_snapshot_from_paths(Path::new(STATUSLINE_JSON_PATH), cache.as_deref())
}

pub(crate) fn load_statusline_snapshot_from_paths(
    statusline_path: &Path,
    cache_path: Option<&Path>,
) -> StatuslineSnapshot {
    let tmp_entry = read_quota_file(statusline_path);
    let cache_entry = cache_path.and_then(read_quota_file);

    let conversation_id = tmp_entry.as_ref().and_then(|(_, val, _)| {
        val.get("conversation_id")
            .or_else(|| val.get("session_id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    });
    let total_output_tokens = tmp_entry.as_ref().and_then(|(_, val, _)| {
        val.get("context_window")
            .and_then(|cw| cw.get("total_output_tokens"))
            .and_then(|v| v.as_u64())
    });

    let tmp_quota = tmp_entry
        .as_ref()
        .map(|(m, _, q)| (*m, q))
        .filter(|(_, q)| q.has_any_bucket());
    let cache_quota = cache_entry
        .as_ref()
        .map(|(m, _, q)| (*m, q))
        .filter(|(_, q)| q.has_any_bucket());

    let quota = match (tmp_quota, cache_quota) {
        (Some((Some(tm), q_tmp)), Some((Some(cm), q_cache))) => {
            if tm > cm {
                if let Some(cp) = cache_path {
                    let _ = write_quota_cache_atomic(cp, q_tmp);
                }
                q_tmp.clone()
            } else {
                q_cache.clone()
            }
        }
        (Some((_, q_tmp)), Some((_, _))) => q_tmp.clone(),
        (Some((tm, q_tmp)), None) => {
            if let Some(cp) = cache_path {
                let cache_mtime = fs::metadata(cp).ok().and_then(|m| m.modified().ok());
                if cache_mtime.is_none() || matches!((tm, cache_mtime), (Some(t), Some(c)) if t > c)
                {
                    let _ = write_quota_cache_atomic(cp, q_tmp);
                }
            }
            q_tmp.clone()
        }
        (None, Some((_, q_cache))) => q_cache.clone(),
        (None, None) => QuotaInfo::default(),
    };

    let stamp = check_statusline_stamp_from_paths(statusline_path, cache_path);
    StatuslineSnapshot {
        quota,
        conversation_id,
        total_output_tokens,
        stamp,
    }
}

pub fn load_quota_info() -> QuotaInfo {
    load_statusline_snapshot().quota
}

static QUOTA_REFRESH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

struct QuotaRefreshGuard;

impl Drop for QuotaRefreshGuard {
    fn drop(&mut self) {
        QUOTA_REFRESH_IN_FLIGHT.store(false, Ordering::Release);
    }
}

pub fn is_quota_refresh_in_flight() -> bool {
    QUOTA_REFRESH_IN_FLIGHT.load(Ordering::Acquire)
}

/// Fetches live quota buckets headlessly via `agy -p "/usage" --output-format json` and atomically writes `cache_path`.
pub(crate) fn refresh_quota_via_agy_with_paths(
    agy_bin: &Path,
    cache_path: &Path,
    timeout: Duration,
) -> Result<QuotaInfo, String> {
    let mut cmd = Command::new(agy_bin);
    cmd.args(["-p", "/usage", "--output-format", "json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if Path::new("/tmp").is_dir() {
        cmd.current_dir("/tmp");
    }

    let mut child = spawn_with_etxtbsy_retry(&mut cmd)
        .map_err(|err| format!("无法启动 `agy -p /usage` 获取配额：{err}"))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_handle = thread::spawn(move || {
        stdout_pipe
            .and_then(|p| io::read_to_string(p).ok())
            .unwrap_or_default()
    });
    let stderr_handle = thread::spawn(move || {
        stderr_pipe
            .and_then(|p| io::read_to_string(p).ok())
            .unwrap_or_default()
    });

    let started = Instant::now();
    let exit_status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err("`agy -p /usage` 获取配额超时".to_string());
                }
                thread::sleep(Duration::from_millis(40));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(format!("等待 `agy -p /usage` 失败：{err}"));
            }
        }
    };

    let stdout_str = stdout_handle.join().unwrap_or_default();
    let stderr_str = stderr_handle.join().unwrap_or_default();
    let trimmed = stdout_str.trim();

    let val = serde_json::from_str::<serde_json::Value>(trimmed)
        .ok()
        .or_else(|| {
            trimmed
                .lines()
                .rev()
                .find(|line| line.trim_start().starts_with('{'))
                .and_then(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
        })
        .ok_or_else(|| {
            let err_hint = stderr_str.lines().next().unwrap_or("").trim();
            format!(
                "`agy -p /usage` 返回非 JSON 输出（exit {:?}）{}",
                exit_status.code(),
                if err_hint.is_empty() {
                    String::new()
                } else {
                    format!(": {err_hint}")
                }
            )
        })?;

    let quota = parse_quota_from_value(&val);
    if !quota.has_any_bucket() {
        return Err("`agy -p /usage` 返回结果缺少有效配额桶".to_string());
    }
    write_quota_cache_atomic(cache_path, &quota)
        .map_err(|err| format!("写入配额缓存失败：{err}"))?;
    Ok(quota)
}

/// Triggers a non-blocking deduplicated background `/usage` quota refresh.
pub fn trigger_background_quota_refresh() -> bool {
    if cfg!(test) {
        return false;
    }
    let Some(cache_path) = quota_cache_path() else {
        return false;
    };
    if QUOTA_REFRESH_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    let agy_bin = resolve_agy_binary();
    thread::spawn(move || {
        let _guard = QuotaRefreshGuard;
        let _ = refresh_quota_via_agy_with_paths(&agy_bin, &cache_path, Duration::from_secs(20));
    });
    true
}

/// Loads all main Antigravity conversations ordered by most recently modified.
pub fn load_sessions_from_default_db() -> Vec<SessionItem> {
    let Some(path) = default_db_path() else {
        return fallback_sessions();
    };
    if !path.exists() {
        return fallback_sessions();
    }

    match load_sessions_from_db_with_repairs(&path, !cfg!(test)) {
        Ok(items) if !items.is_empty() => items,
        _ => fallback_sessions(),
    }
}

fn load_deleted_conversation_ids_in_dir(base_dir: &Path) -> HashSet<String> {
    let path = base_dir.join("deleted_conversations.txt");
    let Ok(raw) = fs::read_to_string(path) else {
        return HashSet::new();
    };
    raw.lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn load_sessions_from_db(path: &Path) -> rusqlite::Result<Vec<SessionItem>> {
    load_sessions_from_db_with_repairs(path, true)
}

pub fn load_sessions_from_db_with_repairs(
    path: &Path,
    sync_repairs: bool,
) -> rusqlite::Result<Vec<SessionItem>> {
    let base_dir_opt = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(antigravity_cli_dir);
    let deleted_ids = base_dir_opt
        .as_deref()
        .map(load_deleted_conversation_ids_in_dir)
        .unwrap_or_default();
    let mut custom_titles = base_dir_opt
        .as_deref()
        .map(load_custom_session_titles_in_dir)
        .unwrap_or_default();
    let created_sessions = base_dir_opt
        .as_deref()
        .map(load_created_sessions_in_dir)
        .unwrap_or_default();
    let mut custom_titles_dirty = false;
    let mut pbtxt_repairs: Vec<(String, String)> = Vec::new();
    let mut db_repairs: Vec<(String, String)> = Vec::new();
    let mut meta_repairs: Vec<(String, i64, String)> = Vec::new();
    let mut missing_created_inserts: Vec<(String, CreatedSessionRecord)> = Vec::new();

    let mut sessions = {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;

        let mut stmt = conn.prepare(
            "SELECT
                conversation_id,
                CASE WHEN trim(title) = '' THEN substr(conversation_id, 1, 8) ELSE title END,
                preview,
                workspace_uris,
                strftime('%Y-%m-%d %H:%M:%S', last_modified_time, 'localtime'),
                COALESCE(source, ''),
                COALESCE(step_count, 0),
                COALESCE(last_modified_time, '')
             FROM conversation_summaries
             WHERE (nesting_depth = 0 OR nesting_depth IS NULL)
               AND (parent_conversation_id = '' OR parent_conversation_id IS NULL)
               AND (agent_name = '' OR agent_name IS NULL)
             ORDER BY last_modified_time DESC",
        )?;

        let rows = stmt.query_map([], |row| {
            let raw_uris: String = row.get(3)?;
            let source: String = row.get(5)?;
            let step_count: i64 = row.get(6)?;
            let raw_last_mod: String = row.get(7)?;
            Ok((
                SessionItem {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    preview: row.get(2)?,
                    workspace: parse_workspace_uris(&raw_uris),
                    updated_at: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                },
                source,
                step_count,
                raw_last_mod,
            ))
        })?;

        let mut loaded = Vec::new();
        for row in rows {
            let (mut item, source, step_count, raw_last_mod) = row?;
            if deleted_ids.contains(&item.id)
                || item.workspace.contains("ratatui-anticli-companion")
                || item.workspace.contains("ratatui-anticli-btw")
            {
                continue;
            }
            let transcript_info = base_dir_opt
                .as_deref()
                .and_then(|b| inspect_transcript_fallback(b, &item.id));
            let has_persisted_session = step_count > 0
                || source == "ratatui-anticli"
                || transcript_info.is_some()
                || custom_titles.contains_key(&item.id)
                || created_sessions.contains_key(&item.id);
            if !has_persisted_session {
                continue;
            }

            if item.updated_at.is_empty()
                || item.updated_at.starts_with("0001-01-01")
                || raw_last_mod.starts_with("0001-01-01")
            {
                if let Some((_, local_dt, _)) = &transcript_info {
                    item.updated_at = local_dt.clone();
                } else if let Some(rec) = created_sessions.get(&item.id) {
                    item.updated_at = rec.created_at.clone();
                } else {
                    item.updated_at = now_local_datetime_str();
                }
            }
            if step_count <= 0
                && let Some((line_cnt, _, raw_db_dt)) = &transcript_info
            {
                meta_repairs.push((item.id.clone(), *line_cnt as i64, raw_db_dt.clone()));
            }

            let db_title = item.title.clone();
            let effective_title = if let Some(saved_title) = custom_titles.get(&item.id).cloned() {
                if let Some(base_dir) = base_dir_opt.as_deref() {
                    let needs_pbtxt_repair = match read_annotation_pbtxt_title(base_dir, &item.id) {
                        Some((pb_title, _)) => pb_title != saved_title,
                        None => true,
                    };
                    if needs_pbtxt_repair {
                        pbtxt_repairs.push((item.id.clone(), saved_title.clone()));
                    }
                }
                saved_title
            } else if let Some(base_dir) = base_dir_opt.as_deref()
                && let Some((pbtxt_title, has_trailing_nl)) =
                    read_annotation_pbtxt_title(base_dir, &item.id)
            {
                if has_trailing_nl && source != "ratatui-anticli" {
                    custom_titles.insert(item.id.clone(), pbtxt_title.clone());
                    custom_titles_dirty = true;
                }
                pbtxt_title
            } else {
                db_title.clone()
            };

            if effective_title != db_title {
                db_repairs.push((item.id.clone(), effective_title.clone()));
            }
            item.title = effective_title;
            loaded.push(item);
        }
        loaded
    };

    for (cid, rec) in &created_sessions {
        if deleted_ids.contains(cid) || sessions.iter().any(|s| &s.id == cid) {
            continue;
        }
        let title = custom_titles
            .get(cid)
            .cloned()
            .unwrap_or_else(|| rec.title.clone());
        let updated_at = base_dir_opt
            .as_deref()
            .and_then(|b| inspect_transcript_fallback(b, cid))
            .map(|(_, dt, _)| dt)
            .unwrap_or_else(|| rec.created_at.clone());
        sessions.push(SessionItem {
            id: cid.clone(),
            title: title.clone(),
            preview: String::new(),
            workspace: rec.workspace.clone(),
            updated_at,
        });
        missing_created_inserts.push((
            cid.clone(),
            CreatedSessionRecord {
                workspace: rec.workspace.clone(),
                title,
                created_at: rec.created_at.clone(),
            },
        ));
    }

    sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));

    if sync_repairs && let Some(base_dir) = base_dir_opt.as_deref() {
        if custom_titles_dirty {
            let _ = save_custom_session_titles_in_dir(base_dir, &custom_titles);
        }
        if !pbtxt_repairs.is_empty() {
            let annotations_dir = base_dir.join("annotations");
            if fs::create_dir_all(&annotations_dir).is_ok() {
                for (sid, title) in &pbtxt_repairs {
                    if validate_session_id(sid).is_ok() {
                        let pbtxt_path = annotations_dir.join(format!("{sid}.pbtxt"));
                        let _ =
                            atomic_write_bytes(&pbtxt_path, format_pbtxt_title(title).as_bytes());
                    }
                }
            }
        }
        if (!db_repairs.is_empty()
            || !meta_repairs.is_empty()
            || !missing_created_inserts.is_empty())
            && path.exists()
            && let Ok(rw_conn) = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
        {
            if let Ok(mut update_stmt) = rw_conn
                .prepare("UPDATE conversation_summaries SET title = ?1 WHERE conversation_id = ?2")
            {
                for (sid, title) in &db_repairs {
                    let _ = update_stmt.execute(params![title, sid]);
                }
            }
            if let Ok(mut meta_stmt) = rw_conn.prepare(
                "UPDATE conversation_summaries SET step_count = ?1, last_modified_time = ?2
                 WHERE conversation_id = ?3 AND step_count <= 0",
            ) {
                for (sid, steps, db_ts) in &meta_repairs {
                    let _ = meta_stmt.execute(params![steps, db_ts, sid]);
                }
            }
            if !missing_created_inserts.is_empty() {
                let app_dir = base_dir.to_string_lossy().into_owned();
                if let Ok(mut ins_stmt) = rw_conn.prepare(
                    "INSERT OR IGNORE INTO conversation_summaries (
                        conversation_id, title, preview, step_count,
                        last_modified_time, workspace_uris, status, source,
                        project_id, agent_name, parent_conversation_id, nesting_depth,
                        battle_id, winning_conversation_id, not_fully_idle, killed,
                        last_user_input_time, last_user_input_step_index, app_data_dir, group_id
                     ) VALUES (
                        ?1, ?2, '', 0,
                        strftime('%Y-%m-%d %H:%M:%f+00:00', 'now'), ?3, 'DONE', 'ratatui-anticli',
                        '', '', '', 0,
                        '', '', 0, 0,
                        strftime('%Y-%m-%d %H:%M:%f+00:00', 'now'), -1, ?4, ''
                     )",
                ) {
                    for (cid, rec) in &missing_created_inserts {
                        let ws_uris = encode_workspace_uris_json(&rec.workspace);
                        let _ = ins_stmt.execute(params![cid, rec.title, ws_uris, app_dir]);
                    }
                }
            }
        }
    }

    Ok(group_sessions_by_workspace(sessions))
}

/// Returns `pinned_sessions.json` path storing session IDs pinned to the top of each workspace group.
pub fn pinned_sessions_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|d| d.join("ratatui_pinned_sessions.json"))
}

pub fn read_pinned_session_ids_from_path(path: &Path) -> HashSet<String> {
    load_json_opt::<Vec<String>>(path)
        .map(|v| v.into_iter().collect())
        .unwrap_or_default()
}

pub fn write_pinned_session_ids_to_path(path: &Path, pinned: &HashSet<String>) -> io::Result<()> {
    let ordered: BTreeSet<&String> = pinned.iter().collect();
    save_json_atomic(path, &ordered)
}

/// Loads pinned session IDs from `~/.gemini/antigravity-cli/ratatui_pinned_sessions.json`.
pub fn load_pinned_session_ids() -> HashSet<String> {
    pinned_sessions_path()
        .map(|path| read_pinned_session_ids_from_path(&path))
        .unwrap_or_default()
}

/// Persists pinned session IDs atomically into `~/.gemini/antigravity-cli/ratatui_pinned_sessions.json`.
pub fn save_pinned_session_ids(pinned: &HashSet<String>) -> io::Result<()> {
    let path = pinned_sessions_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_pinned_session_ids_to_path(&path, pinned)
}

/// Returns `ratatui_collapsed_workspaces.json` path storing collapsed sidebar workspace paths.
pub fn collapsed_workspaces_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|d| d.join("ratatui_collapsed_workspaces.json"))
}

pub fn read_collapsed_workspaces_from_path(path: &Path) -> HashSet<String> {
    load_json_opt::<Vec<String>>(path)
        .map(|v| v.into_iter().collect())
        .unwrap_or_default()
}

pub fn write_collapsed_workspaces_to_path(
    path: &Path,
    collapsed: &HashSet<String>,
) -> io::Result<()> {
    let ordered: BTreeSet<&String> = collapsed.iter().collect();
    save_json_atomic(path, &ordered)
}

/// Loads collapsed workspace paths from `~/.gemini/antigravity-cli/ratatui_collapsed_workspaces.json`.
pub fn load_collapsed_workspaces() -> HashSet<String> {
    let Some(path) = collapsed_workspaces_path() else {
        return HashSet::new();
    };
    read_collapsed_workspaces_from_path(&path)
}

/// Persists collapsed workspace paths to `~/.gemini/antigravity-cli/ratatui_collapsed_workspaces.json`.
pub fn save_collapsed_workspaces(collapsed: &HashSet<String>) -> io::Result<()> {
    let path = collapsed_workspaces_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_collapsed_workspaces_to_path(&path, collapsed)
}

/// Returns `ratatui_archived_sessions.json` path storing archived session IDs and virtual folders.
pub fn archived_sessions_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|d| d.join("ratatui_archived_sessions.json"))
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

pub fn read_archive_store_from_path(path: &Path) -> ArchiveStore {
    let Ok(raw) = fs::read_to_string(path) else {
        return ArchiveStore::default();
    };
    if let Ok(mut store) = serde_json::from_str::<ArchiveStore>(&raw) {
        store.normalize();
        return store;
    }
    if let Ok(ids) = serde_json::from_str::<Vec<String>>(&raw) {
        return ArchiveStore {
            archived_ids: ids.into_iter().collect(),
            folders: Vec::new(),
            session_folders: BTreeMap::new(),
        };
    }
    ArchiveStore::default()
}

pub fn write_archive_store_to_path(path: &Path, store: &ArchiveStore) -> io::Result<()> {
    let mut normalized = store.clone();
    normalized.normalize();
    save_json_atomic(path, &normalized)
}

/// Loads `ArchiveStore` from `~/.gemini/antigravity-cli/ratatui_archived_sessions.json`.
pub fn load_archive_store() -> ArchiveStore {
    let Some(path) = archived_sessions_path() else {
        return ArchiveStore::default();
    };
    read_archive_store_from_path(&path)
}

/// Persists `ArchiveStore` into `~/.gemini/antigravity-cli/ratatui_archived_sessions.json`.
pub fn save_archive_store(store: &ArchiveStore) -> io::Result<()> {
    let path = archived_sessions_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_archive_store_to_path(&path, store)
}

#[cfg(test)]
pub fn read_archived_session_ids_from_path(path: &Path) -> HashSet<String> {
    read_archive_store_from_path(path)
        .archived_ids
        .into_iter()
        .collect()
}

#[cfg(test)]
pub fn write_archived_session_ids_to_path(
    path: &Path,
    archived: &HashSet<String>,
) -> io::Result<()> {
    let ordered: BTreeSet<&String> = archived.iter().collect();
    save_json_atomic(path, &ordered)
}

/// Returns `ratatui_session_models.json` path storing per-session explicit model selections.
pub fn session_models_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|d| d.join("ratatui_session_models.json"))
}

pub fn read_session_models_from_path(path: &Path) -> HashMap<String, String> {
    load_json_or_default(path)
}

pub fn write_session_models_to_path(
    path: &Path,
    models: &HashMap<String, String>,
) -> io::Result<()> {
    let ordered: BTreeMap<&String, &String> = models.iter().collect();
    save_json_atomic(path, &ordered)
}

/// Loads persisted per-session model selections from `~/.gemini/antigravity-cli/ratatui_session_models.json`.
pub fn load_session_models() -> HashMap<String, String> {
    let Some(path) = session_models_path() else {
        return HashMap::new();
    };
    read_session_models_from_path(&path)
}

/// Persists per-session model selections into `~/.gemini/antigravity-cli/ratatui_session_models.json`.
pub fn save_session_models(models: &HashMap<String, String>) -> io::Result<()> {
    let path = session_models_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_session_models_to_path(&path, models)
}

/// Maps a raw transcript `step.model` slug (e.g. `gemini-pro-orchestrator-neon`) to its clean
/// display label (e.g. `Orchestrator (Neon)`). Returns `None` for internal worker slugs like
/// `gemini-flash-worker-agy` so an Orchestrator executor step never overrides the session's model.
pub fn resolve_model_slug_to_display(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("flash-worker") || lower.contains("worker-agy") {
        return None;
    }
    let discovered = current_discovered_models();
    if let Some(found) = discovered
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(trimmed) || m.label.eq_ignore_ascii_case(trimmed))
    {
        return Some(found.label.clone());
    }
    let mapped = match lower.as_str() {
        "gemini-pro-orchestrator-neon" => "Orchestrator (Neon)",
        "gemini-pro-orchestrator" | "gemini-pro-orchestrator-carbon" => "Orchestrator (Carbon)",
        "gemini-pro-orchestrator-argon" => "Orchestrator (Argon)",
        "gemini-4-neon-xhigh" => "Gemini 4 Neon (XHigh)",
        "gemini-4-neon-high" => "Gemini 4 Neon (High)",
        "gemini-4-neon-medium" => "Gemini 4 Neon (Medium)",
        "gemini-4-neon-low" => "Gemini 4 Neon (Low)",
        "gemini-4-hydrogen-xhigh" => "Gemini 4 Hydrogen (XHigh)",
        "gemini-4-hydrogen-high" => "Gemini 4 Hydrogen (High)",
        "gemini-4-hydrogen-medium" => "Gemini 4 Hydrogen (Medium)",
        "gemini-4-hydrogen-low" => "Gemini 4 Hydrogen (Low)",
        "gemini-4-carbon-high" => "Gemini 4 Carbon (High)",
        "gemini-4-carbon-medium" => "Gemini 4 Carbon (Medium)",
        "gemini-4-carbon-low" => "Gemini 4 Carbon (Low)",
        "gemini-4-argon-high" => "Gemini 4 Argon (High)",
        "gemini-4-argon-medium" => "Gemini 4 Argon (Medium)",
        "gemini-4-argon-low" => "Gemini 4 Argon (Low)",
        "gemini-3.8-flash-high" => "Gemini 3.8 Flash (High)",
        "gemini-3.8-flash-medium" => "Gemini 3.8 Flash (Medium)",
        "gemini-3.8-flash-low" => "Gemini 3.8 Flash (Low)",
        "claude-opus-5-5-high" => "Claude Opus 5.5 (High)",
        "claude-opus-5-5-medium" => "Claude Opus 5.5 (Medium)",
        "claude-opus-5-5-low" => "Claude Opus 5.5 (Low)",
        "claude-sonnet-5-5-high" => "Claude Sonnet 5.5 (High)",
        "claude-sonnet-5-5-medium" => "Claude Sonnet 5.5 (Medium)",
        "claude-sonnet-5-5-low" => "Claude Sonnet 5.5 (Low)",
        "gpt-oss-120b-medium" => "GPT-OSS 120B (Medium)",
        _ => return None,
    };
    Some(mapped.to_string())
}

/// Request payload for an ephemeral `/btw` side question that never mutates the parent conversation.
#[derive(Debug, Clone)]
pub struct BtwRequest {
    pub workspace_dir: String,
    pub model_display: String,
    pub orchestrator_settings_json: Option<String>,
    pub prompt: String,
}

/// Outcome returned by the background `/btw` side-question worker.
#[derive(Debug, Clone)]
pub struct BtwOutcome {
    pub response_text: Option<String>,
    pub error_message: Option<String>,
}

const BTW_RETRY_BACKOFF_MS: &[u64] = &[400];

/// Executes a standalone ephemeral `/btw` side question via
/// `agy --dangerously-skip-permissions --mode plan --output-format stream-json -p=<prompt>`
/// inside an isolated `/tmp/ratatui-anticli-btw` directory and deletes the temporary conversation immediately after.
pub fn run_btw_side_question_cancellable(
    req: BtwRequest,
    cancel_flag: Arc<AtomicBool>,
    child_slot: TurnChildSlot,
) -> BtwOutcome {
    let agy_bin = resolve_agy_binary();
    run_btw_side_question_with_options(
        req,
        &agy_bin,
        Path::new(BTW_INTERNAL_WORKSPACE),
        BTW_RETRY_BACKOFF_MS,
        true,
        cancel_flag,
        child_slot,
    )
}

pub(crate) fn run_btw_side_question_with_options(
    req: BtwRequest,
    agy_bin: &Path,
    btw_workspace: &Path,
    retry_backoff_ms: &[u64],
    cleanup_storage: bool,
    cancel_flag: Arc<AtomicBool>,
    child_slot: TurnChildSlot,
) -> BtwOutcome {
    let _ = fs::create_dir_all(btw_workspace);
    let max_attempts = retry_backoff_ms.len() + 1;

    for attempt in 1..=max_attempts {
        if cancel_flag.load(Ordering::Acquire) {
            return BtwOutcome {
                response_text: None,
                error_message: Some("已取消本次 `/btw` 侧问。".to_string()),
            };
        }

        let mut cmd = Command::new(agy_bin);
        cmd.current_dir(btw_workspace)
            .arg("--dangerously-skip-permissions")
            .arg("--mode")
            .arg("plan")
            .arg("--output-format")
            .arg("stream-json");

        if !req.workspace_dir.trim().is_empty() && Path::new(&req.workspace_dir).is_dir() {
            cmd.arg("--add-dir").arg(&req.workspace_dir);
        }
        if let Some(slug) = model_display_to_agy_slug(&req.model_display) {
            cmd.arg("--model").arg(slug);
        }
        if let Some(settings_json) = &req.orchestrator_settings_json
            && !settings_json.trim().is_empty()
        {
            cmd.arg("--settings").arg(settings_json);
        }
        cmd.arg(format!("-p={}", req.prompt))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = match spawn_child_with_parent_death_sig(cmd) {
            Ok(c) => c,
            Err(e) => {
                return BtwOutcome {
                    response_text: None,
                    error_message: Some(format!("无法启动 `/btw` 侧问进程：{e}")),
                };
            }
        };

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stderr_handle = std::thread::spawn(move || {
            let mut buf = String::new();
            if let Some(mut err) = stderr_pipe {
                let _ = err.read_to_string(&mut buf);
            }
            buf
        });

        let child_arc: SharedChildHandle = Arc::new(Mutex::new(child));
        if let Ok(mut slot) = child_slot.lock() {
            *slot = Some(Arc::clone(&child_arc));
        }

        let mut streamed_text = String::new();
        let mut response_text: Option<String> = None;
        let mut error_text: Option<String> = None;
        let mut result_status_ok: Option<bool> = None;
        let mut ephemeral_conv_id: Option<String> = None;

        if let Some(out) = stdout_pipe {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if cancel_flag.load(Ordering::Acquire) {
                    if let Ok(mut c) = child_arc.lock() {
                        let _ = c.kill();
                    }
                    break;
                }
                match parse_stream_json_line(&line) {
                    Some(StreamJsonEvent::Init {
                        conversation_id: Some(cid),
                    }) => {
                        ephemeral_conv_id = Some(cid);
                    }
                    Some(StreamJsonEvent::StepDelta {
                        conversation_id,
                        text_delta,
                    }) => {
                        if let Some(cid) = conversation_id {
                            ephemeral_conv_id = Some(cid);
                        }
                        if let Some(d) = text_delta {
                            streamed_text.push_str(&d);
                        }
                    }
                    Some(StreamJsonEvent::ErrorNotice { message }) => {
                        error_text = Some(message);
                    }
                    Some(StreamJsonEvent::Result {
                        conversation_id,
                        status_ok,
                        response,
                        error,
                        ..
                    }) => {
                        result_status_ok = Some(status_ok);
                        if let Some(cid) = conversation_id {
                            ephemeral_conv_id = Some(cid);
                        }
                        if let Some(resp) = response
                            && !resp.trim().is_empty()
                        {
                            response_text = Some(resp);
                        }
                        if let Some(err) = error
                            && !err.trim().is_empty()
                        {
                            error_text = Some(err);
                        }
                    }
                    Some(StreamJsonEvent::Init {
                        conversation_id: None,
                    })
                    | None => {}
                }
            }
        }

        let status = child_arc.lock().ok().and_then(|mut c| c.wait().ok());
        if let Ok(mut slot) = child_slot.lock() {
            *slot = None;
        }
        let stderr_raw = stderr_handle.join().unwrap_or_default();

        // Immediately clean up the ephemeral `/btw` conversation so it never pollutes sidebar or DB
        if cleanup_storage && let Some(cid) = ephemeral_conv_id {
            let _ = delete_session_in_storage(&cid);
        }

        if cancel_flag.load(Ordering::Acquire) {
            return BtwOutcome {
                response_text: None,
                error_message: Some("已取消本次 `/btw` 侧问。".to_string()),
            };
        }

        let final_resp = response_text.or_else(|| {
            (!streamed_text.trim().is_empty()
                && result_status_ok != Some(false)
                && error_text.is_none())
            .then_some(streamed_text)
        });
        if let Some(resp) = final_resp {
            return BtwOutcome {
                response_text: Some(resp),
                error_message: None,
            };
        }

        let filtered_stderr: Vec<&str> = stderr_raw
            .lines()
            .map(str::trim)
            .filter(|line| {
                !line.is_empty()
                    && !line
                        .get(..8)
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("warning:"))
            })
            .collect();
        let raw_err = error_text
            .or_else(|| (!filtered_stderr.is_empty()).then(|| filtered_stderr.join("\n")))
            .unwrap_or_else(|| {
                format!(
                    "`/btw` 未返回回答（退出码 {:?}）",
                    status.and_then(|s| s.code())
                )
            });

        if attempt < max_attempts
            && is_transient_agy_network_error(&raw_err)
            && !cancel_flag.load(Ordering::Acquire)
        {
            let backoff_ms = retry_backoff_ms
                .get(attempt - 1)
                .copied()
                .or_else(|| retry_backoff_ms.last().copied())
                .unwrap_or(400);
            if !sleep_cancellable(Duration::from_millis(backoff_ms), &cancel_flag) {
                return BtwOutcome {
                    response_text: None,
                    error_message: Some("已取消本次 `/btw` 侧问。".to_string()),
                };
            }
            continue;
        }

        return BtwOutcome {
            response_text: None,
            error_message: Some(humanize_agy_error_with_attempts(&raw_err, attempt)),
        };
    }

    unreachable!("btw retry loop always returns")
}

pub const RATATUI_ASK_ANSWER_PREFIX: &str = "Answered via RatatuiAntiCli interactive popup";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentQuestionItem {
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub is_multi_select: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentQuestionAnswer {
    pub question: String,
    pub selected: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskBridgeRequest {
    pub request_id: String,
    pub session_id: String,
    pub conversation_id: String,
    pub questions: Vec<AgentQuestionItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskBridgeResponse {
    pub cancelled: bool,
    #[serde(default)]
    pub answers: Vec<AgentQuestionAnswer>,
}

#[derive(Debug)]
pub struct IncomingAgentQuestion {
    pub request: AskBridgeRequest,
    pub reply_tx: mpsc::Sender<AskBridgeResponse>,
}

static ACTIVE_ASK_SOCK: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

fn active_ask_sock_slot() -> &'static Mutex<Option<PathBuf>> {
    ACTIVE_ASK_SOCK.get_or_init(|| Mutex::new(None))
}

pub fn set_active_ask_sock(path: Option<PathBuf>) {
    *active_ask_sock_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = path;
}

pub fn active_ask_sock() -> Option<PathBuf> {
    active_ask_sock_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub struct AskQuestionBridgeServer {
    sock_path: PathBuf,
    stop_flag: Arc<AtomicBool>,
}

impl AskQuestionBridgeServer {
    pub fn start_default() -> io::Result<(Self, Receiver<IncomingAgentQuestion>)> {
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let (server, rx) = Self::start_in_dir(&dir)?;
        set_active_ask_sock(Some(server.sock_path.clone()));
        Ok((server, rx))
    }

    pub fn start_in_dir(dir: &Path) -> io::Result<(Self, Receiver<IncomingAgentQuestion>)> {
        use std::os::unix::net::UnixListener;

        fs::create_dir_all(dir)?;
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| (d.as_nanos() & 0xffff_ffff) as u32)
            .unwrap_or(0);
        let sock_path = dir.join(format!("ask_{:x}_{:x}.sock", std::process::id(), nonce));
        let _ = fs::remove_file(&sock_path);

        let listener = UnixListener::bind(&sock_path)?;
        listener.set_nonblocking(true)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600));
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let (tx, rx) = mpsc::channel::<IncomingAgentQuestion>();

        thread::spawn(move || {
            while !stop_clone.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let tx_client = tx.clone();
                        thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                            let mut reader = BufReader::new(&stream);
                            let mut line = String::new();
                            if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                                return;
                            }
                            let Ok(req) = serde_json::from_str::<AskBridgeRequest>(line.trim())
                            else {
                                return;
                            };
                            let (reply_tx, reply_rx) = mpsc::channel::<AskBridgeResponse>();
                            if tx_client
                                .send(IncomingAgentQuestion {
                                    request: req,
                                    reply_tx,
                                })
                                .is_err()
                            {
                                return;
                            }
                            let resp = reply_rx.recv_timeout(Duration::from_secs(295)).unwrap_or(
                                AskBridgeResponse {
                                    cancelled: true,
                                    answers: Vec::new(),
                                },
                            );
                            if let Ok(json) = serde_json::to_string(&resp) {
                                let mut w = &stream;
                                let _ = w.write_all(format!("{json}\n").as_bytes());
                                let _ = w.flush();
                            }
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok((
            Self {
                sock_path,
                stop_flag,
            },
            rx,
        ))
    }

    #[cfg(test)]
    pub fn sock_path(&self) -> &Path {
        &self.sock_path
    }
}

impl Drop for AskQuestionBridgeServer {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        {
            let mut slot = active_ask_sock_slot()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if slot.as_ref() == Some(&self.sock_path) {
                *slot = None;
            }
        }
        let _ = fs::remove_file(&self.sock_path);
    }
}

pub fn global_hooks_json_path() -> Option<PathBuf> {
    antigravity_config_dir().map(|d| d.join("hooks.json"))
}

/// Quotes a filesystem path for POSIX shells using single quotes when it contains spaces
/// or shell metacharacters, while keeping plain safe paths unquoted.
pub fn shell_quote_posix_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    if !s.is_empty()
        && s.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+' | ':' | '@')
        })
    {
        return s.into_owned();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub(crate) fn resolve_hook_target_exe(
    current_exe: &Path,
    prod_exe: Option<&Path>,
) -> Option<PathBuf> {
    let normalized = current_exe.to_string_lossy().replace('\\', "/");
    if normalized.contains("/target/debug/deps/") || normalized.contains("/target/release/deps/") {
        return None;
    }
    if (normalized.contains("/target/debug/") || normalized.contains("/target/release/"))
        && let Some(prod) = prod_exe
        && prod.is_file()
    {
        return Some(prod.to_path_buf());
    }
    Some(current_exe.to_path_buf())
}

pub fn ensure_ask_question_hook_in_path(hooks_path: &Path, exe_path: &Path) -> io::Result<()> {
    let (mut root_map, had_bom) = match fs::read_to_string(hooks_path) {
        Ok(raw) => {
            let has_bom = raw.starts_with('\u{FEFF}');
            let trimmed = raw.trim_start_matches('\u{FEFF}').trim();
            if trimmed.is_empty() {
                (serde_json::Map::new(), has_bom)
            } else {
                match serde_json::from_str::<serde_json::Value>(trimmed) {
                    Ok(serde_json::Value::Object(map)) => (map, has_bom),
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "{} 根节点不是 JSON Object，拒绝覆盖以保护用户配置",
                                hooks_path.display()
                            ),
                        ));
                    }
                    Err(err) => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "解析 {} 失败（{err}），拒绝覆盖以保护用户配置",
                                hooks_path.display()
                            ),
                        ));
                    }
                }
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => (serde_json::Map::new(), false),
        Err(err) => return Err(err),
    };
    let command_str = format!("{} --ask-hook-bridge", shell_quote_posix_path(exe_path));
    let desired_entry = serde_json::json!({
        "PreToolUse": [
            {
                "matcher": "ask_question",
                "hooks": [
                    {
                        "type": "command",
                        "command": command_str,
                        "timeout": 300
                    }
                ]
            }
        ]
    });
    const HOOK_KEY: &str = "ratatui-anticli-ask-question";
    if !had_bom && root_map.get(HOOK_KEY) == Some(&desired_entry) {
        return Ok(());
    }
    root_map.insert(HOOK_KEY.to_string(), desired_entry);
    save_json_atomic(hooks_path, &serde_json::Value::Object(root_map))
}

pub fn ensure_ask_question_hook_registered() -> io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    let Some(hooks_path) = global_hooks_json_path() else {
        return Ok(());
    };
    let exe_path = std::env::current_exe()?;
    let prod_exe = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".local/share/ratatui-anticli/ratatui-anticli"));
    let Some(target_exe) = resolve_hook_target_exe(&exe_path, prod_exe.as_deref()) else {
        return Ok(());
    };
    ensure_ask_question_hook_in_path(&hooks_path, &target_exe)
}

pub fn parse_ask_question_hook_stdin(
    raw: &str,
    env_session_id: Option<&str>,
) -> Option<AskBridgeRequest> {
    let val = serde_json::from_str::<serde_json::Value>(raw.trim()).ok()?;
    let tc = val.get("toolCall")?;
    let name = tc.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
    if name != "ask_question" {
        return None;
    }
    let conversation_id = val
        .get("conversationId")
        .or_else(|| val.get("conversation_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let request_id = tc
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(generate_session_uuid);
    let session_id = env_session_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| conversation_id.clone());

    let raw_questions = tc.get("args").and_then(|a| a.get("questions"))?;
    let parsed_questions: Vec<AgentQuestionItem> = match raw_questions {
        serde_json::Value::Array(_) => serde_json::from_value(raw_questions.clone()).ok()?,
        serde_json::Value::String(s) => serde_json::from_str(s).ok()?,
        _ => return None,
    };
    let questions: Vec<AgentQuestionItem> = parsed_questions
        .into_iter()
        .map(|mut q| {
            q.question = q.question.trim().to_string();
            q.options = q
                .options
                .into_iter()
                .map(|o| o.trim().to_string())
                .filter(|o| !o.is_empty())
                .collect();
            q
        })
        .filter(|q| !q.question.is_empty())
        .collect();
    if questions.is_empty() {
        return None;
    }
    Some(AskBridgeRequest {
        request_id,
        session_id,
        conversation_id,
        questions,
    })
}

pub fn format_ask_hook_decision_json(resp: &AskBridgeResponse) -> String {
    if resp.cancelled {
        return serde_json::json!({
            "decision": "deny",
            "reason": format!(
                "{RATATUI_ASK_ANSWER_PREFIX}: User dismissed/cancelled the question dialog without choosing an option. Please proceed with your best judgment or ask in plain text."
            )
        })
        .to_string();
    }
    let mut lines = vec![format!(
        "{RATATUI_ASK_ANSWER_PREFIX} (do not re-call ask_question for these questions):"
    )];
    for (idx, ans) in resp.answers.iter().enumerate() {
        let joined = if ans.selected.is_empty() {
            "(skipped)".to_string()
        } else {
            ans.selected.join(", ")
        };
        lines.push(format!("Q{} ({}): {}", idx + 1, ans.question, joined));
    }
    serde_json::json!({
        "decision": "deny",
        "reason": lines.join("\n"),
    })
    .to_string()
}

pub fn run_ask_hook_bridge_with_sock(
    stdin_raw: &str,
    sock_path: Option<&Path>,
    env_session_id: Option<&str>,
) -> String {
    let allow_json = "{\"decision\":\"allow\"}".to_string();
    let Some(sock) = sock_path else {
        return allow_json;
    };
    let Some(req) = parse_ask_question_hook_stdin(stdin_raw, env_session_id) else {
        return allow_json;
    };
    let Ok(stream) = std::os::unix::net::UnixStream::connect(sock) else {
        return allow_json;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_read_timeout(Some(Duration::from_secs(295)));
    let Ok(payload) = serde_json::to_string(&req) else {
        return allow_json;
    };
    let mut writer = &stream;
    if writer.write_all(format!("{payload}\n").as_bytes()).is_err() || writer.flush().is_err() {
        return allow_json;
    }
    let mut reader = BufReader::new(&stream);
    let mut resp_line = String::new();
    if reader.read_line(&mut resp_line).is_err() || resp_line.trim().is_empty() {
        return allow_json;
    }
    let Ok(resp) = serde_json::from_str::<AskBridgeResponse>(resp_line.trim()) else {
        return allow_json;
    };
    format_ask_hook_decision_json(&resp)
}

pub fn run_ask_hook_bridge_stdio() -> io::Result<()> {
    let mut stdin_raw = String::new();
    io::stdin().read_to_string(&mut stdin_raw)?;
    let sock_path = std::env::var_os("RATATUI_ANTICLI_ASK_SOCK")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let env_session_id = std::env::var("RATATUI_ANTICLI_SESSION_ID").ok();
    let out =
        run_ask_hook_bridge_with_sock(&stdin_raw, sock_path.as_deref(), env_session_id.as_deref());
    let mut stdout = io::stdout();
    writeln!(stdout, "{out}")?;
    stdout.flush()
}

/// Collects a compact `git status --short` & `git diff --stat` summary for `/diff`.
pub fn collect_workspace_git_diff_summary(workspace: &str) -> String {
    let ws = Path::new(workspace);
    if !ws.is_dir() {
        return format!("工作区目录不存在：`{workspace}`");
    }
    let mut status_cmd = Command::new("git");
    status_cmd.arg("-C").arg(ws).args(["status", "--short"]);
    let status_out = run_command_output_with_timeout(&mut status_cmd, Duration::from_secs(3));
    let Ok(status_out) = status_out else {
        return "无法执行 `git` 命令查看当前工作区改动。".to_string();
    };
    if !status_out.status.success() {
        return format!("当前工作区 `{workspace}` 不是 Git 仓库。");
    }
    let status_txt = String::from_utf8_lossy(&status_out.stdout)
        .trim()
        .to_string();
    let mut diff_cmd = Command::new("git");
    diff_cmd.arg("-C").arg(ws).args(["diff", "--stat"]);
    let stat_txt = run_command_output_with_timeout(&mut diff_cmd, Duration::from_secs(3))
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();

    if status_txt.is_empty() && stat_txt.is_empty() {
        return format!("当前工作区 `{workspace}` 干净，暂无未提交改动。");
    }
    let mut out = format!("**工作区 Git 改动概览**（`{workspace}`）：\n");
    if !status_txt.is_empty() {
        let preview: Vec<&str> = status_txt.lines().take(20).collect();
        out.push_str("\n```text\n");
        out.push_str(&preview.join("\n"));
        if status_txt.lines().count() > 20 {
            out.push_str("\n…（更多改动请查看右侧「改动与产物」）");
        }
        out.push_str("\n```\n");
    }
    if !stat_txt.is_empty() {
        let preview: Vec<&str> = stat_txt.lines().take(15).collect();
        out.push_str("\n```text\n");
        out.push_str(&preview.join("\n"));
        out.push_str("\n```");
    }
    out
}

/// Persisted Private Mode selections (`session_ids` and `workspaces`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PrivateModeConfig {
    #[serde(default)]
    pub session_ids: BTreeSet<String>,
    #[serde(default)]
    pub workspaces: BTreeSet<String>,
}

/// Returns `ratatui_private_mode.json` path storing private session IDs and workspace paths.
pub fn private_mode_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|d| d.join("ratatui_private_mode.json"))
}

pub fn read_private_mode_from_path(path: &Path) -> (HashSet<String>, HashSet<String>) {
    let Some(cfg) = load_json_opt::<PrivateModeConfig>(path) else {
        return (HashSet::new(), HashSet::new());
    };
    (
        cfg.session_ids.into_iter().collect(),
        cfg.workspaces.into_iter().collect(),
    )
}

pub fn write_private_mode_to_path(
    path: &Path,
    session_ids: &HashSet<String>,
    workspaces: &HashSet<String>,
) -> io::Result<()> {
    let cfg = PrivateModeConfig {
        session_ids: session_ids.iter().cloned().collect(),
        workspaces: workspaces.iter().cloned().collect(),
    };
    save_json_atomic(path, &cfg)
}

/// Loads Private Mode session IDs and workspace paths from `~/.gemini/antigravity-cli/ratatui_private_mode.json`.
#[cfg_attr(test, allow(dead_code))]
pub fn load_private_mode() -> (HashSet<String>, HashSet<String>) {
    let Some(path) = private_mode_path() else {
        return (HashSet::new(), HashSet::new());
    };
    read_private_mode_from_path(&path)
}

/// Persists Private Mode session IDs and workspace paths to `~/.gemini/antigravity-cli/ratatui_private_mode.json`.
pub fn save_private_mode(
    session_ids: &HashSet<String>,
    workspaces: &HashSet<String>,
) -> io::Result<()> {
    let path = private_mode_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_private_mode_to_path(&path, session_ids, workspaces)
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

/// Returns `ratatui_window_size.json` path storing last user-adjusted terminal dimensions.
pub fn window_size_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|d| d.join("ratatui_window_size.json"))
}

pub fn read_window_dimensions_from_path(path: &Path) -> Option<WindowDimensions> {
    let parsed = load_json_opt::<WindowDimensions>(path)?;
    Some(WindowDimensions::clamped(parsed.columns, parsed.lines))
}

pub fn write_window_dimensions_to_path(path: &Path, dims: WindowDimensions) -> io::Result<()> {
    let clamped = WindowDimensions::clamped(dims.columns, dims.lines);
    save_json_atomic(path, &clamped)
}

pub fn load_window_dimensions() -> Option<WindowDimensions> {
    let path = window_size_path()?;
    read_window_dimensions_from_path(&path)
}

pub fn load_window_dimensions_or_default() -> WindowDimensions {
    load_window_dimensions().unwrap_or_default()
}

pub fn save_window_dimensions(dims: WindowDimensions) -> io::Result<()> {
    let path = window_size_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_window_dimensions_to_path(&path, dims)
}

/// Returns `ratatui_last_session.json` path storing the most recently active session ID.
pub fn last_session_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|d| d.join("ratatui_last_session.json"))
}

pub fn read_last_session_from_path(path: &Path) -> Option<String> {
    let val = load_json_opt::<serde_json::Value>(path)?;
    val.get("session_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

pub fn write_last_session_to_path(path: &Path, session_id: &str) -> io::Result<()> {
    let trimmed = session_id.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let payload = serde_json::json!({
        "session_id": trimmed,
    });
    save_json_atomic(path, &payload)
}

pub fn load_last_session_id() -> Option<String> {
    let path = last_session_path()?;
    read_last_session_from_path(&path)
}

pub fn save_last_session_id(session_id: &str) -> io::Result<()> {
    let path = last_session_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_last_session_to_path(&path, session_id)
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

pub fn ui_settings_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|d| d.join("ui_settings.json"))
}

pub fn read_ui_settings_from_path(path: &Path) -> UiSettings {
    let mut cfg = UiSettings::default();
    let Some(val) = load_json_opt::<serde_json::Value>(path) else {
        return cfg;
    };
    if let Some(theme_id) = val.get("theme_id").and_then(|v| v.as_str()) {
        cfg.theme_preset = crate::theme::ThemePreset::from_id(theme_id);
    }
    if let Some(font) = val
        .get("font_family")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cfg.font_family = font.to_string();
    }
    if let Some(sz) = val.get("font_size").and_then(|v| v.as_u64()) {
        cfg.font_size = (sz as u16).clamp(8, 20);
    }
    if let Some(tips) = val.get("show_help_tips").and_then(|v| v.as_bool()) {
        cfg.show_help_tips = tips;
    }
    cfg.normalized()
}

pub fn ui_settings_payload_json(settings: &UiSettings) -> serde_json::Value {
    let norm = settings.clone().normalized();
    let theme = norm.theme_preset.theme();
    serde_json::json!({
        "theme_id": norm.theme_preset.id(),
        "bg_hex": theme.bg_hex(),
        "fg_hex": theme.fg_hex(),
        "is_light": theme.is_light,
        "font_family": norm.font_family,
        "font_size": norm.font_size,
        "show_help_tips": norm.show_help_tips,
    })
}

pub fn write_ui_settings_to_path(path: &Path, settings: &UiSettings) -> io::Result<()> {
    let payload = ui_settings_payload_json(settings);
    save_json_atomic(path, &payload)
}

/// Bidirectional newline-delimited JSON Unix socket client for the rounded GTK3/VTE host shell
/// (`src/macos_shell.py`), eliminating periodic file polling on both sides.
#[derive(Clone, Default)]
pub struct HostIpcClient {
    #[cfg(unix)]
    writer: Arc<Mutex<Option<std::os::unix::net::UnixStream>>>,
}

impl HostIpcClient {
    #[cfg(unix)]
    pub fn connect_to_path(
        sock_path: &Path,
        on_window_state: impl Fn(bool) + Send + 'static,
    ) -> io::Result<Self> {
        let stream = std::os::unix::net::UnixStream::connect(sock_path)?;
        let reader_stream = stream.try_clone()?;
        thread::Builder::new()
            .name("anticli-host-ipc-rx".into())
            .spawn(move || {
                let reader = BufReader::new(reader_stream);
                for line in reader.lines().map_while(Result::ok) {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
                        && val.get("type").and_then(|v| v.as_str()) == Some("window_state")
                        && let Some(maximized) = val.get("maximized").and_then(|v| v.as_bool())
                    {
                        on_window_state(maximized);
                    }
                }
            })?;
        Ok(Self {
            writer: Arc::new(Mutex::new(Some(stream))),
        })
    }

    pub fn connect_from_env(on_window_state: impl Fn(bool) + Send + 'static) -> Option<Self> {
        if cfg!(test) {
            return None;
        }
        #[cfg(unix)]
        {
            let path = std::env::var_os("RATATUI_ANTICLI_HOST_SOCK").filter(|v| !v.is_empty())?;
            Self::connect_to_path(Path::new(&path), on_window_state).ok()
        }
        #[cfg(not(unix))]
        {
            let _ = on_window_state;
            None
        }
    }

    pub fn send_json_value(&self, val: &serde_json::Value) -> bool {
        #[cfg(unix)]
        {
            let Ok(mut line) = serde_json::to_string(val) else {
                return false;
            };
            line.push('\n');
            let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            let Some(stream) = guard.as_mut() else {
                return false;
            };
            if stream.write_all(line.as_bytes()).is_ok() && stream.flush().is_ok() {
                return true;
            }
            *guard = None;
            false
        }
        #[cfg(not(unix))]
        {
            let _ = val;
            false
        }
    }

    pub fn send_window_action(&self, seq: u64, action: &str) -> bool {
        self.send_json_value(&serde_json::json!({
            "type": "window_action",
            "seq": seq,
            "action": action,
        }))
    }

    pub fn send_ui_settings(&self, settings: &UiSettings) -> bool {
        self.send_json_value(&serde_json::json!({
            "type": "ui_settings",
            "settings": ui_settings_payload_json(settings),
        }))
    }

    pub fn send_modal_overlay_json(&self, modal_payload: &serde_json::Value) -> bool {
        let mut obj = modal_payload.as_object().cloned().unwrap_or_default();
        obj.insert("type".into(), serde_json::Value::String("modal".into()));
        self.send_json_value(&serde_json::Value::Object(obj))
    }
}

pub fn load_ui_settings() -> UiSettings {
    ui_settings_path()
        .map(|p| read_ui_settings_from_path(&p))
        .unwrap_or_default()
}

pub fn save_ui_settings(settings: &UiSettings) -> io::Result<()> {
    let path = ui_settings_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_ui_settings_to_path(&path, settings)
}

/// Daily TODO item persisted for the local calendar day and auto-expired the next day.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TodoItem {
    pub id: u64,
    pub text: String,
    pub done: bool,
    pub created_date: String,
}

/// Returns `~/.gemini/antigravity-cli/ratatui_todos.json` path.
pub fn todos_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|d| d.join("ratatui_todos.json"))
}

/// Removes empty entries and TODO items whose `created_date` is not `today` (`YYYY-MM-DD`).
pub fn prune_expired_todos(items: &mut Vec<TodoItem>, today: &str) -> bool {
    let before = items.len();
    items.retain(|item| item.created_date == today && !item.text.trim().is_empty());
    items.len() != before
}

/// Reads TODO items from `path` and filters out any entries not matching `today`.
pub fn read_todos_from_path(path: &Path, today: &str) -> (Vec<TodoItem>, bool) {
    let Some(mut items) = load_json_opt::<Vec<TodoItem>>(path) else {
        return (Vec::new(), false);
    };
    let changed = prune_expired_todos(&mut items, today);
    (items, changed)
}

/// Atomically writes TODO items to `path`.
pub fn write_todos_to_path(path: &Path, items: &[TodoItem]) -> io::Result<()> {
    save_json_atomic(path, items)
}

/// Loads today's active TODO list, cleaning up yesterday's expired items on disk if needed.
pub fn load_today_todos(today: &str) -> Vec<TodoItem> {
    let Some(path) = todos_path() else {
        return Vec::new();
    };
    let (items, expired) = read_todos_from_path(&path, today);
    if expired {
        let _ = write_todos_to_path(&path, &items);
    }
    items
}

/// Saves today's TODO list to disk.
pub fn save_today_todos(items: &[TodoItem]) -> io::Result<()> {
    let path = todos_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_todos_to_path(&path, items)
}

#[derive(Default)]
struct ResizeQueueState {
    pending: Option<WindowDimensions>,
    worker_spawned: bool,
}

static RESIZE_QUEUE: OnceLock<Arc<(Mutex<ResizeQueueState>, std::sync::Condvar)>> = OnceLock::new();

/// Queues a non-blocking host terminal window resize on a serialized background worker.
pub fn enqueue_host_window_resize(target: WindowDimensions) {
    let clamped = WindowDimensions::clamped(target.columns, target.lines);
    let queue = RESIZE_QUEUE.get_or_init(|| {
        Arc::new((
            Mutex::new(ResizeQueueState::default()),
            std::sync::Condvar::new(),
        ))
    });

    let mut guard = queue.0.lock().unwrap_or_else(|e| e.into_inner());
    guard.pending = Some(clamped);
    let need_spawn = !guard.worker_spawned;
    if need_spawn {
        guard.worker_spawned = true;
    }
    queue.1.notify_one();
    drop(guard);

    if need_spawn {
        let q = Arc::clone(queue);
        let _ = thread::Builder::new()
            .name("anticli-win-resize".into())
            .spawn(move || {
                loop {
                    let next_target = {
                        let mut state = q.0.lock().unwrap_or_else(|e| e.into_inner());
                        while state.pending.is_none() {
                            state = q.1.wait(state).unwrap_or_else(|e| e.into_inner());
                        }
                        state.pending.take()
                    };
                    if let Some(target) = next_target {
                        apply_host_window_resize(target);
                        thread::sleep(Duration::from_millis(25));
                    }
                }
            });
    }
}

fn apply_host_window_resize(target: WindowDimensions) {
    // 1. Query current TTY columns/rows as live grid baseline.
    let (cur_cols, cur_rows) = match ratatui::crossterm::terminal::size() {
        Ok((c, r)) if c > 0 && r > 0 => (c, r),
        _ => return,
    };

    if cur_cols == target.columns && cur_rows == target.lines {
        return;
    }

    // 2. Emit dtterm CSI 8 resize sequence (honored by xterm/kitty/wezterm/some VTE terminals).
    let esc = format!("\x1b[8;{};{}t", target.lines, target.columns);
    if let Ok(mut tty) = fs::OpenOptions::new().write(true).open("/dev/tty") {
        let _ = io::Write::write_all(&mut tty, esc.as_bytes());
        let _ = io::Write::flush(&mut tty);
    }

    // 3. On KDE Plasma Wayland (Alacritty ignores CSI 8), resize via KWin 6 script using logical geometry.
    let _ = try_kwin_resize_to_grid(cur_cols, cur_rows, target.columns, target.lines);
}

const KWIN_TARGET_WINDOW_PREAMBLE: &str = r#"
const isTarget = function(c) {
    if (!c) return false;
    const cls = String(c.resourceClass || "");
    const name = String(c.resourceName || "");
    const cap = String(c.caption || "");
    return cls.indexOf("RatatuiAntiCli") !== -1
        || name.indexOf("RatatuiAntiCli") !== -1
        || cap.indexOf("RatatuiAntiCli") !== -1;
};
let w = isTarget(workspace.activeWindow) ? workspace.activeWindow : null;
if (!w && workspace.windowList) {
    const list = workspace.windowList();
    for (let i = 0; i < list.length; i++) {
        if (isTarget(list[i])) {
            w = list[i];
            break;
        }
    }
}
if (!w) w = workspace.activeWindow;
if (!w) return;
try {
    if (w.fullScreen) w.fullScreen = false;
    if (w.setMaximize) w.setMaximize(false, false);
    if (w.quickTileMode !== undefined && w.quickTileMode !== 0) w.quickTileMode = 0;
} catch (e) {}
"#;

fn run_kwin_temp_script(tag: &str, js_code: &str) -> bool {
    let qdbus_bin = ["qdbus6", "qdbus"].into_iter().find(|bin| {
        Command::new(bin)
            .arg("--help")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok()
    });
    let Some(qdbus) = qdbus_bin else {
        return false;
    };

    let plugin_name = format!("ratatui_anticli_{tag}_{}", std::process::id());
    let script_path = std::env::temp_dir().join(format!("{plugin_name}.js"));
    if atomic_write_bytes(&script_path, js_code.as_bytes()).is_err() {
        return false;
    }

    let _ = Command::new(qdbus)
        .args([
            "org.kde.KWin",
            "/Scripting",
            "org.kde.kwin.Scripting.unloadScript",
            &plugin_name,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let load_out = Command::new(qdbus)
        .args([
            "org.kde.KWin",
            "/Scripting",
            "org.kde.kwin.Scripting.loadScript",
            &script_path.to_string_lossy(),
            &plugin_name,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();

    let mut applied = false;
    if let Ok(out) = load_out
        && out.status.success()
    {
        let raw_id = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !raw_id.is_empty() && raw_id != "-1" {
            let candidates: Vec<String> = if raw_id.starts_with('/') {
                vec![raw_id]
            } else {
                vec![format!("/Scripting/Script{raw_id}"), format!("/{raw_id}")]
            };
            for obj_path in candidates {
                let run_ok = Command::new(qdbus)
                    .args(["org.kde.KWin", &obj_path, "org.kde.kwin.Script.run"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if run_ok {
                    applied = true;
                    thread::sleep(Duration::from_millis(20));
                    break;
                }
            }
        }
    }

    let _ = Command::new(qdbus)
        .args([
            "org.kde.KWin",
            "/Scripting",
            "org.kde.kwin.Scripting.unloadScript",
            &plugin_name,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = fs::remove_file(&script_path);
    applied
}

fn try_kwin_resize_to_grid(
    cur_cols: u16,
    cur_rows: u16,
    target_cols: u16,
    target_lines: u16,
) -> bool {
    let bezel_px = if std::env::var_os("RATATUI_ANTICLI_ROUNDED_HOST").is_some() {
        16
    } else {
        0
    };
    let js_code = format!(
        "(function() {{\n\
            {KWIN_TARGET_WINDOW_PREAMBLE}\n\
            const g = w.frameGeometry;\n\
            const cg = w.clientGeometry || g;\n\
            const decoW = Math.max(0, g.width - cg.width) + {bezel_px};\n\
            const decoH = Math.max(0, g.height - cg.height) + {bezel_px};\n\
            const cellW = Math.max(4.0, (cg.width - {bezel_px}) / {cur_cols});\n\
            const cellH = Math.max(8.0, (cg.height - {bezel_px}) / {cur_rows});\n\
            const maxArea = workspace.clientArea(KWin.MaximizeArea, w);\n\
            const nw = Math.max(480, Math.min(Math.round(decoW + ({target_cols}) * cellW), Math.floor(maxArea.width)));\n\
            const nh = Math.max(280, Math.min(Math.round(decoH + ({target_lines}) * cellH), Math.floor(maxArea.height)));\n\
            let nx = g.x;\n\
            let ny = g.y;\n\
            if (nx + nw > maxArea.x + maxArea.width) {{\n\
                nx = Math.max(maxArea.x, maxArea.x + maxArea.width - nw);\n\
            }}\n\
            if (ny + nh > maxArea.y + maxArea.height) {{\n\
                ny = Math.max(maxArea.y, maxArea.y + maxArea.height - nh);\n\
            }}\n\
            w.frameGeometry = {{ x: nx, y: ny, width: nw, height: nh }};\n\
        }})();\n"
    );
    run_kwin_temp_script("resize", &js_code)
}

#[derive(Default)]
struct MoveQueueState {
    pending_dx: i32,
    pending_dy: i32,
    worker_spawned: bool,
}

static MOVE_QUEUE: OnceLock<Arc<(Mutex<MoveQueueState>, std::sync::Condvar)>> = OnceLock::new();

/// Queues non-blocking whole-window translation (`Ctrl+Alt+方向键`) on a serialized worker,
/// accumulating rapid deltas so consecutive key presses move smoothly without drops.
pub fn enqueue_host_window_move(dx_px: i32, dy_px: i32) {
    if dx_px == 0 && dy_px == 0 {
        return;
    }
    let queue = MOVE_QUEUE.get_or_init(|| {
        Arc::new((
            Mutex::new(MoveQueueState::default()),
            std::sync::Condvar::new(),
        ))
    });

    let mut guard = queue.0.lock().unwrap_or_else(|e| e.into_inner());
    guard.pending_dx = guard.pending_dx.saturating_add(dx_px);
    guard.pending_dy = guard.pending_dy.saturating_add(dy_px);
    let need_spawn = !guard.worker_spawned;
    if need_spawn {
        guard.worker_spawned = true;
    }
    queue.1.notify_one();
    drop(guard);

    if need_spawn {
        let q = Arc::clone(queue);
        let _ = thread::Builder::new()
            .name("anticli-win-move".into())
            .spawn(move || {
                loop {
                    let (dx, dy) = {
                        let mut state = q.0.lock().unwrap_or_else(|e| e.into_inner());
                        while state.pending_dx == 0 && state.pending_dy == 0 {
                            state = q.1.wait(state).unwrap_or_else(|e| e.into_inner());
                        }
                        let dx = std::mem::take(&mut state.pending_dx);
                        let dy = std::mem::take(&mut state.pending_dy);
                        (dx, dy)
                    };
                    if dx != 0 || dy != 0 {
                        let _ = try_kwin_move_by(dx, dy);
                        thread::sleep(Duration::from_millis(20));
                    }
                }
            });
    }
}

fn try_kwin_move_by(dx_px: i32, dy_px: i32) -> bool {
    let js_code = format!(
        "(function() {{\n\
            {KWIN_TARGET_WINDOW_PREAMBLE}\n\
            const g = w.frameGeometry;\n\
            const maxArea = workspace.clientArea(KWin.MaximizeArea, w);\n\
            const minX = maxArea.x;\n\
            const maxX = Math.max(minX, maxArea.x + maxArea.width - g.width);\n\
            const minY = maxArea.y;\n\
            const maxY = Math.max(minY, maxArea.y + maxArea.height - g.height);\n\
            const nx = Math.round(Math.max(minX, Math.min(g.x + ({dx_px}), maxX)));\n\
            const ny = Math.round(Math.max(minY, Math.min(g.y + ({dy_px}), maxY)));\n\
            w.frameGeometry = {{ x: nx, y: ny, width: g.width, height: g.height }};\n\
        }})();\n"
    );
    run_kwin_temp_script("move", &js_code)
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

/// Renames a session artifact file in-place within its parent directory.
pub fn rename_artifact_on_disk(old_path: &Path, new_name: &str) -> Result<PathBuf, String> {
    let clean_name = validate_artifact_filename(new_name)?;
    let parent = old_path
        .parent()
        .ok_or_else(|| "无法解析产物所在目录".to_string())?;
    let new_path = parent.join(&clean_name);
    if new_path == old_path {
        return Ok(new_path);
    }
    if !old_path.exists() {
        return Err("原产物文件不存在".into());
    }
    if new_path.exists() {
        return Err("同名文件已存在，请换一个名称".into());
    }
    fs::rename(old_path, &new_path).map_err(|e| format!("重命名失败：{e}"))?;
    Ok(new_path)
}

/// Sanitizes a session title so it is safe to use as a single directory component.
pub fn sanitize_title_for_fs(title: &str) -> String {
    let mut out = String::new();
    for ch in title.trim().chars() {
        if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim_matches(|c: char| c == ' ' || c == '.');
    if trimmed.is_empty() {
        "未命名会话".to_string()
    } else {
        trimmed.to_string()
    }
}

fn collect_artifacts_in_dir(
    root: &Path,
    rel_prefix: &str,
    depth: usize,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<RightFileEntry>,
    max_entries: usize,
) {
    if !root.is_dir() || depth > 2 || out.len() >= max_entries {
        return;
    }
    let Ok(read_dir) = fs::read_dir(root) else {
        return;
    };
    let mut entries: Vec<PathBuf> = read_dir.flatten().map(|e| e.path()).collect();
    entries.sort();

    for path in entries {
        if out.len() >= max_entries {
            break;
        }
        let Some(name_os) = path.file_name() else {
            continue;
        };
        let name = name_os.to_string_lossy();
        if name.starts_with('.') || name.ends_with(".metadata.json") || name.ends_with(".pb") {
            continue;
        }
        let label = if rel_prefix.is_empty() {
            name.to_string()
        } else {
            format!("{rel_prefix}/{name}")
        };
        if path.is_dir() {
            collect_artifacts_in_dir(&path, &label, depth + 1, seen, out, max_entries);
        } else if path.is_file() {
            let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if seen.insert(canon) {
                out.push(RightFileEntry {
                    kind: RightFileKind::Artifact,
                    label,
                    full_path: path,
                });
            }
        }
    }
}

/// Parses `git status --porcelain` lines into `RightFileEntry` entries, deduplicated against `seen`.
pub fn parse_git_porcelain_output(
    workspace: &str,
    porcelain_out: &str,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<RightFileEntry>,
    max_entries: usize,
) {
    let ws_root = Path::new(workspace);
    for line in porcelain_out.lines() {
        if out.len() >= max_entries {
            break;
        }
        if line.len() < 4 || !line.is_char_boundary(2) || !line.is_char_boundary(3) {
            continue;
        }
        let xy = &line[..2];
        let mut rel = line[3..].trim();
        if let Some((_, new_part)) = rel.rsplit_once(" -> ") {
            rel = new_part.trim();
        }
        let rel = rel.trim_matches('"');
        if rel.is_empty() {
            continue;
        }
        let kind = if xy == "??" {
            RightFileKind::GitUntracked
        } else if xy.contains('A') {
            RightFileKind::GitAdded
        } else {
            RightFileKind::GitModified
        };
        let full_path = ws_root.join(rel);
        let canon = fs::canonicalize(&full_path).unwrap_or_else(|_| full_path.clone());
        if seen.insert(canon) {
            out.push(RightFileEntry {
                kind,
                label: rel.to_string(),
                full_path,
            });
        }
    }
}

type TranscriptFilesCacheKey = (PathBuf, String, String, bool);
type TranscriptFilesCacheEntry = (TranscriptStamp, Vec<(PathBuf, RightFileKind)>);
static TRANSCRIPT_FILES_CACHE: OnceLock<
    Mutex<HashMap<TranscriptFilesCacheKey, TranscriptFilesCacheEntry>>,
> = OnceLock::new();

fn is_ignored_workspace_dir_name(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "__pycache__" | "node_modules" | "target" | "dist" | "build" | "venv" | "Assets"
        )
}

fn is_ignored_workspace_file_name(name: &str, is_workspace_root: bool) -> bool {
    if name.starts_with('.')
        || name.ends_with('~')
        || name.ends_with(".tmp")
        || name.ends_with(".swp")
        || name.ends_with(".pyc")
        || name.ends_with(".metadata.json")
        || name.ends_with(".pb")
    {
        return true;
    }
    is_workspace_root && matches!(name, "GEMINI.md" | "AGENTS.md" | "CLAUDE.md")
}

fn format_right_file_label(path: &Path, workspace: &str) -> String {
    if let Ok(rel) = path.strip_prefix(Path::new(workspace))
        && !rel.as_os_str().is_empty()
    {
        return rel.to_string_lossy().into_owned();
    }
    if let Ok(rel) = path.strip_prefix("/mnt/mydata/Antigravity/Assets")
        && !rel.as_os_str().is_empty()
    {
        return rel.to_string_lossy().into_owned();
    }
    let comps: Vec<String> = path
        .iter()
        .filter_map(|c| {
            let s = c.to_string_lossy();
            if s == "/" { None } else { Some(s.into_owned()) }
        })
        .collect();
    if comps.is_empty() {
        path.to_string_lossy().into_owned()
    } else {
        let start = comps.len().saturating_sub(3);
        comps[start..].join("/")
    }
}

fn extract_write_or_edit_tool_path(tc: &serde_json::Value) -> Option<(PathBuf, bool)> {
    let name = tc
        .get("name")
        .or_else(|| tc.get("tool_name"))
        .and_then(|v| v.as_str())?;
    let is_edit = match name {
        "write_file" | "default_api:write_file" => false,
        "edit_file" | "default_api:edit_file" => true,
        _ => return None,
    };
    let args_val = tc.get("args").or_else(|| tc.get("arguments"))?;
    let owned_parsed;
    let args_obj = match args_val {
        serde_json::Value::String(raw) => {
            owned_parsed = serde_json::from_str::<serde_json::Value>(raw).ok()?;
            &owned_parsed
        }
        other => other,
    };
    let raw_path = args_obj
        .get("Path")
        .or_else(|| args_obj.get("path"))
        .and_then(|v| v.as_str())?
        .trim();
    if raw_path.is_empty() {
        return None;
    }
    let clean = if raw_path.starts_with('"') {
        serde_json::from_str::<String>(raw_path)
            .unwrap_or_else(|_| raw_path.trim_matches('"').to_string())
    } else {
        raw_path.to_string()
    };
    if clean.is_empty() {
        None
    } else {
        Some((PathBuf::from(clean), is_edit))
    }
}

fn extract_file_uris_from_markdown(content: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut rest = content;
    while let Some(pos) = rest.find("file:///") {
        let after_scheme = &rest[pos + "file://".len()..];
        let end = after_scheme
            .find(['#', ')', ' ', '\t', '\r', '\n', '"', '\'', '<', '>', ']'])
            .unwrap_or(after_scheme.len());
        let raw_path = &after_scheme[..end];
        if raw_path.len() > 1 {
            out.push(PathBuf::from(percent_decode_str(raw_path)));
        }
        rest = &after_scheme[end..];
    }
    out
}

fn collect_transcript_session_files(
    cli_dir: &Path,
    session_id: &str,
    workspace: &str,
    is_git_ws: bool,
) -> Vec<(PathBuf, RightFileKind)> {
    let transcript_path = transcript_path_in_dir(cli_dir, session_id);
    let Ok(meta) = fs::metadata(&transcript_path) else {
        return Vec::new();
    };
    let Ok(modified) = meta.modified() else {
        return Vec::new();
    };
    let stamp: TranscriptStamp = (meta.len(), modified);
    let cache_key = (
        cli_dir.to_path_buf(),
        session_id.to_string(),
        workspace.to_string(),
        is_git_ws,
    );
    let cache = TRANSCRIPT_FILES_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some((cached_stamp, cached_entries)) = guard.get(&cache_key)
        && *cached_stamp == stamp
    {
        return cached_entries.clone();
    }

    let Ok(file) = File::open(&transcript_path) else {
        return Vec::new();
    };
    let ws_path = Path::new(workspace);
    let global_assets_root = Path::new("/mnt/mydata/Antigravity/Assets");
    let kdenlive_root = Path::new("/mnt/mydata/KdenliveFile");
    let tmp_root = Path::new("/tmp");
    let is_excluded_path = |p: &Path| -> bool {
        if p.starts_with(cli_dir) || (p.starts_with(tmp_root) && !p.starts_with(ws_path)) {
            return true;
        }
        let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
            return true;
        };
        let is_ws_root = p.parent() == Some(ws_path);
        is_ignored_workspace_file_name(fname, is_ws_root)
    };

    let mut entries: Vec<(PathBuf, RightFileKind)> = Vec::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(step) = serde_json::from_str::<TranscriptStep>(&line) else {
            continue;
        };
        for tc in &step.tool_calls {
            let Some((path, is_edit)) = extract_write_or_edit_tool_path(tc) else {
                continue;
            };
            if is_excluded_path(&path) {
                continue;
            }
            let kind = if (path.starts_with(ws_path) && !is_git_ws)
                || path.starts_with(global_assets_root)
                || path.starts_with(kdenlive_root)
            {
                RightFileKind::Artifact
            } else if is_edit {
                RightFileKind::GitModified
            } else {
                RightFileKind::Artifact
            };
            entries.push((path, kind));
        }

        if step.step_type == "PLANNER_RESPONSE" {
            for path in extract_file_uris_from_markdown(&step.content) {
                let in_deliverable_root = path.starts_with(ws_path)
                    || path.starts_with(global_assets_root)
                    || path.starts_with(kdenlive_root);
                if !in_deliverable_root || is_excluded_path(&path) {
                    continue;
                }
                entries.push((path, RightFileKind::Artifact));
            }
        }
    }

    // Put the most recently touched/linked deliverables first.
    entries.reverse();
    if let Ok(mut guard) = cache.lock() {
        guard.insert(cache_key, (stamp, entries.clone()));
    }
    entries
}

fn collect_non_git_workspace_files(
    workspace_root: &Path,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<RightFileEntry>,
    max_entries: usize,
) {
    if !workspace_root.is_dir() || out.len() >= max_entries {
        return;
    }

    let mut collected: Vec<(SystemTime, String, PathBuf)> = Vec::new();
    let mut visited_entries = 0usize;
    let mut queue: VecDeque<(PathBuf, String, usize)> = VecDeque::new();
    queue.push_back((workspace_root.to_path_buf(), String::new(), 0));

    while let Some((dir, rel_prefix, depth)) = queue.pop_front() {
        if depth > 4 || visited_entries >= 1000 {
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        children.sort();
        for path in children {
            visited_entries += 1;
            if visited_entries > 1000 {
                break;
            }
            let Some(name_os) = path.file_name() else {
                continue;
            };
            let name = name_os.to_string_lossy();
            if path.is_dir() {
                if !is_ignored_workspace_dir_name(&name) && depth < 4 {
                    let sub_rel = if rel_prefix.is_empty() {
                        name.to_string()
                    } else {
                        format!("{rel_prefix}/{name}")
                    };
                    queue.push_back((path, sub_rel, depth + 1));
                }
            } else if path.is_file() {
                if is_ignored_workspace_file_name(&name, depth == 0) {
                    continue;
                }
                let rel_label = if rel_prefix.is_empty() {
                    name.to_string()
                } else {
                    format!("{rel_prefix}/{name}")
                };
                let mtime = fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .unwrap_or(UNIX_EPOCH);
                collected.push((mtime, rel_label, path));
            }
        }
    }

    collected.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (_, label, full_path) in collected {
        if out.len() >= max_entries {
            break;
        }
        let canon = fs::canonicalize(&full_path).unwrap_or_else(|_| full_path.clone());
        if seen.insert(canon) {
            out.push(RightFileEntry {
                kind: RightFileKind::Artifact,
                label,
                full_path,
            });
        }
    }
}

/// Collects session artifacts (`Assets/`, `brain/`, transcript deliverables) and workspace changes
/// (Git changes or non-Git workspace deliverables) for the right-bottom panel.
pub fn collect_right_panel_files(
    workspace: &str,
    session_id: &str,
    session_title: &str,
) -> Vec<RightFileEntry> {
    let cli_dir = antigravity_cli_dir();
    collect_right_panel_files_with_cli_dir(cli_dir.as_deref(), workspace, session_id, session_title)
}

pub fn collect_right_panel_files_with_cli_dir(
    cli_dir: Option<&Path>,
    workspace: &str,
    session_id: &str,
    session_title: &str,
) -> Vec<RightFileEntry> {
    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let safe_title = sanitize_title_for_fs(session_title);

    let global_assets = PathBuf::from("/mnt/mydata/Antigravity/Assets").join(&safe_title);
    collect_artifacts_in_dir(&global_assets, "", 0, &mut seen, &mut out, 32);

    let ws_assets = Path::new(workspace).join("Assets").join(&safe_title);
    if ws_assets != global_assets {
        collect_artifacts_in_dir(&ws_assets, "", 0, &mut seen, &mut out, 48);
    }

    if let Some(dir) = cli_dir {
        let brain_dir = dir.join("brain").join(session_id);
        collect_artifacts_in_dir(&brain_dir, "", 0, &mut seen, &mut out, 64);
    }

    let git_output = if Path::new(workspace).is_dir() {
        let mut git_cmd = Command::new("git");
        git_cmd.args([
            "-C",
            workspace,
            "-c",
            "core.quotepath=false",
            "status",
            "--porcelain",
            "-uall",
        ]);
        run_command_output_with_timeout(&mut git_cmd, Duration::from_secs(3))
            .ok()
            .filter(|o| o.status.success())
    } else {
        None
    };
    let is_git_ws = git_output.is_some();

    if let Some(dir) = cli_dir {
        for (path, kind) in collect_transcript_session_files(dir, session_id, workspace, is_git_ws)
        {
            if out.len() >= 96 {
                break;
            }
            if !path.is_file() {
                continue;
            }
            let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if seen.insert(canon) {
                out.push(RightFileEntry {
                    kind,
                    label: format_right_file_label(&path, workspace),
                    full_path: path,
                });
            }
        }
    }

    if let Some(output) = git_output {
        let stdout = String::from_utf8_lossy(&output.stdout);
        parse_git_porcelain_output(workspace, &stdout, &mut seen, &mut out, 96);
    } else {
        let ws_path = Path::new(workspace);
        if ws_path.is_dir() && ws_path != Path::new("/mnt/mydata/Antigravity") {
            collect_non_git_workspace_files(ws_path, &mut seen, &mut out, 96);
        }
    }

    out
}

/// Collects relative file paths inside `workspace` (BFS up to depth 6) for `@` file reference completion.
pub fn collect_workspace_files_for_picker(workspace: &str, limit: usize) -> Vec<String> {
    let root = Path::new(workspace);
    if !root.is_dir() || limit == 0 {
        return Vec::new();
    }

    let mut files = Vec::new();
    let mut queue = std::collections::VecDeque::new();
    queue.push_back((root.to_path_buf(), 0usize));

    while let Some((dir, depth)) = queue.pop_front() {
        if files.len() >= limit || depth > 6 {
            continue;
        }
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = read_dir.flatten().map(|e| e.path()).collect();
        children.sort();
        for path in children {
            if files.len() >= limit {
                break;
            }
            let Some(name_os) = path.file_name() else {
                continue;
            };
            let name = name_os.to_string_lossy();
            if name.starts_with('.')
                || matches!(
                    name.as_ref(),
                    "target" | "node_modules" | "dist" | "build" | "__pycache__" | "out" | "Assets"
                )
            {
                continue;
            }
            if path.is_dir() {
                if depth < 6 {
                    queue.push_back((path, depth + 1));
                }
            } else if path.is_file()
                && let Ok(rel) = path.strip_prefix(root)
            {
                files.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }

    files.sort();
    files
}

fn parse_workspace_uris(raw: &str) -> String {
    if let Ok(uris) = serde_json::from_str::<Vec<String>>(raw)
        && let Some(first) = uris.first()
    {
        let stripped = first.strip_prefix("file://").unwrap_or(first);
        return percent_decode_str(stripped);
    }
    "/mnt/mydata/Antigravity".to_string()
}

/// Encodes a local workspace path into `["file:///..."]` JSON with RFC 3986 percent-encoding (matching `agy`).
fn encode_workspace_uris_json(workspace: &str) -> String {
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
fn percent_decode_str(input: &str) -> String {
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

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub type TranscriptStamp = (u64, SystemTime);

pub struct SessionTranscript {
    pub messages: Vec<ChatMessage>,
    pub model_name: String,
    pub context_tokens: u64,
    pub token_speed_tps: Option<f64>,
    pub is_turn_pending: bool,
    pub stamp: Option<TranscriptStamp>,
}

#[derive(Deserialize)]
struct TranscriptStep {
    #[serde(default)]
    source: String,
    #[serde(rename = "type", default)]
    step_type: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    thinking: String,
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cache_read_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    model: String,
    #[serde(default)]
    tool_calls: Vec<serde_json::Value>,
    #[serde(default)]
    truncated_fields: Vec<String>,
}

struct PendingAssistantTurn {
    has_user_prompt: bool,
    completed: bool,
    thinking_parts: Vec<String>,
    final_answer: Option<(usize, String, bool, String)>,
    fallback_partial: Option<(usize, String, bool, String)>,
}

impl PendingAssistantTurn {
    fn new(has_user_prompt: bool) -> Self {
        Self {
            has_user_prompt,
            completed: false,
            thinking_parts: Vec::new(),
            final_answer: None,
            fallback_partial: None,
        }
    }

    fn flush_into(
        &mut self,
        messages: &mut Vec<ChatMessage>,
        truncated_targets: &mut Vec<(usize, usize, bool)>,
        is_eof: bool,
    ) -> bool {
        if !self.has_user_prompt && self.final_answer.is_none() && self.fallback_partial.is_none() {
            return false;
        }

        // At EOF, if the latest user prompt has not yet received a completed tool-free response,
        // keep the turn pending so the UI renders the live waiting animation instead of partial replies!
        if is_eof && self.has_user_prompt && !self.completed {
            return true;
        }

        let chosen = self.final_answer.take().or_else(|| {
            if !is_eof {
                self.fallback_partial.take()
            } else {
                None
            }
        });

        if let Some((line_idx, content, content_truncated, ts)) = chosen {
            let thinking = if self.thinking_parts.is_empty() {
                None
            } else {
                Some(self.thinking_parts.join("\n\n"))
            };
            let msg_idx = messages.len();
            messages.push(ChatMessage {
                role: MessageRole::Assistant,
                timestamp: ts,
                thinking,
                content,
            });
            if content_truncated {
                truncated_targets.push((line_idx, msg_idx, false));
            }
        }

        *self = Self::new(false);
        false
    }
}

fn transcript_path_in_dir(base_dir: &Path, session_id: &str) -> PathBuf {
    base_dir
        .join("brain")
        .join(session_id)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl")
}

pub fn transcript_path_for_session(session_id: &str) -> Option<PathBuf> {
    antigravity_cli_dir().map(|dir| transcript_path_in_dir(&dir, session_id))
}

fn transcript_line_count_in_dir(base_dir: &Path, session_id: &str) -> usize {
    let path = transcript_path_in_dir(base_dir, session_id);
    let Ok(file) = File::open(path) else {
        return 0;
    };
    BufReader::new(file).lines().count()
}

/// Checks whether `transcript.jsonl` already recorded a completed tool-free `PLANNER_RESPONSE`
/// (`status == "DONE"`) or a completed `/compact` `CHECKPOINT` (`status == "DONE"`)
/// at or after `baseline_lines` with no newer unfinished turn behind it.
fn find_completed_planner_reply_since_in_dir(
    base_dir: &Path,
    session_id: &str,
    baseline_lines: usize,
    submitted_prompt: &str,
) -> Option<String> {
    let path = transcript_path_in_dir(base_dir, session_id);
    let file = File::open(&path).ok()?;
    let mut latest_completed_reply: Option<(usize, String, bool)> = None;
    let mut pending_turn = false;
    let mut current_turn_is_compact = is_compact_slash_prompt(submitted_prompt);
    let mut checkpoint_done_in_turn = false;

    for (line_idx, line) in BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .enumerate()
        .skip(baseline_lines)
    {
        let Ok(step) = serde_json::from_str::<TranscriptStep>(&line) else {
            continue;
        };
        if step.source == "USER_EXPLICIT" && step.step_type == "USER_INPUT" {
            let user_req = extract_user_request(&step.content);
            current_turn_is_compact = is_compact_slash_prompt(&user_req);
            checkpoint_done_in_turn = false;
            latest_completed_reply = None;
            pending_turn = true;
            continue;
        }
        if step.source == "SYSTEM"
            && step.step_type == "CHECKPOINT"
            && step.status.eq_ignore_ascii_case("DONE")
        {
            if current_turn_is_compact {
                checkpoint_done_in_turn = true;
                if latest_completed_reply.is_none() {
                    latest_completed_reply =
                        Some((line_idx, COMPACT_CHECKPOINT_DONE_REPLY.to_string(), false));
                }
                pending_turn = false;
            }
            continue;
        }
        if step.source == "MODEL" && step.step_type == "PLANNER_RESPONSE" {
            let is_done = step.status.eq_ignore_ascii_case("DONE");
            let has_tools = !step.tool_calls.is_empty();
            let content_truncated = step.truncated_fields.iter().any(|f| f == "content");
            let has_text = !step.content.trim().is_empty() || content_truncated;

            if is_done && !has_tools && has_text {
                latest_completed_reply =
                    Some((line_idx, step.content.trim().to_string(), content_truncated));
                pending_turn = false;
            } else if (has_tools || !is_done) && !checkpoint_done_in_turn {
                latest_completed_reply = None;
                pending_turn = true;
            }
        }
    }

    if pending_turn {
        return None;
    }

    let (target_line_idx, mut text, content_truncated) = latest_completed_reply?;
    if content_truncated {
        let full_path = path.with_file_name("transcript_full.jsonl");
        if let Ok(full_file) = File::open(full_path)
            && let Some(Ok(full_line)) = BufReader::new(full_file).lines().nth(target_line_idx)
            && let Ok(full_step) = serde_json::from_str::<TranscriptStep>(&full_line)
        {
            let full_text = full_step.content.trim().to_string();
            if !full_text.is_empty() {
                text = full_text;
            }
        }
    }

    (!text.trim().is_empty()).then_some(text)
}

pub fn check_session_transcript_stamp(session_id: &str) -> Option<TranscriptStamp> {
    let path = transcript_path_for_session(session_id)?;
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    Some((meta.len(), mtime))
}

pub fn load_session_transcript(session: &SessionItem, default_model: &str) -> SessionTranscript {
    let base_dir = antigravity_cli_dir();
    load_session_transcript_in_dir(base_dir.as_deref(), session, default_model)
}

pub(crate) fn load_session_transcript_in_dir(
    base_dir: Option<&Path>,
    session: &SessionItem,
    default_model: &str,
) -> SessionTranscript {
    let mut detected_model = default_model.to_string();
    let mut context_tokens: u64 = 0;

    let Some(path) = base_dir
        .map(|dir| transcript_path_in_dir(dir, &session.id))
        .filter(|p| p.exists())
    else {
        return SessionTranscript {
            messages: fallback_messages_for_session(session),
            model_name: detected_model,
            context_tokens: 0,
            token_speed_tps: None,
            is_turn_pending: false,
            stamp: None,
        };
    };

    let stamp = fs::metadata(&path)
        .ok()
        .and_then(|m| m.modified().ok().map(|t| (m.len(), t)));

    let Ok(file) = File::open(&path) else {
        return SessionTranscript {
            messages: fallback_messages_for_session(session),
            model_name: detected_model,
            context_tokens: 0,
            token_speed_tps: None,
            is_turn_pending: false,
            stamp,
        };
    };

    let reader = BufReader::new(file);
    let mut messages = Vec::new();
    // Pairs of (line_idx_in_jsonl, message_idx, is_user_input) needing untruncated content
    let mut truncated_targets: Vec<(usize, usize, bool)> = Vec::new();
    let mut turn = PendingAssistantTurn::new(false);
    let mut current_turn_is_compact = false;
    let mut checkpoint_done_in_turn = false;
    let mut turn_gen_tokens: u64 = 0;
    let mut turn_gen_secs: i64 = 0;
    let mut last_measured_tps: Option<f64> = None;
    let mut pending_model_gen: Option<(i64, u64)> = None;

    for (line_idx, line) in reader.lines().map_while(Result::ok).enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(step) = serde_json::from_str::<TranscriptStep>(&line) else {
            continue;
        };

        let step_epoch = parse_iso8601_to_epoch(step.created_at.trim());
        if let (Some((start_ep, out_tok)), Some(end_ep)) = (pending_model_gen.take(), step_epoch)
            && out_tok > 0
            && end_ep >= start_ep
            && (end_ep - start_ep) <= 600
        {
            let dt = (end_ep - start_ep).max(1);
            turn_gen_tokens = turn_gen_tokens.saturating_add(out_tok);
            turn_gen_secs = turn_gen_secs.saturating_add(dt);
        }

        let content_truncated = step.truncated_fields.iter().any(|f| f == "content");
        let ts = format_iso_local_datetime(&step.created_at);

        if step.source == "USER_EXPLICIT" && step.step_type == "USER_INPUT" {
            if let Some(m) = extract_model_selection(&step.content) {
                detected_model = m;
            }
            let user_text = extract_user_request(&step.content);
            if !user_text.is_empty() {
                if turn_gen_tokens > 0 && turn_gen_secs > 0 {
                    last_measured_tps = Some(turn_gen_tokens as f64 / turn_gen_secs as f64);
                }
                turn_gen_tokens = 0;
                turn_gen_secs = 0;

                // Flush any previous user turn as at most ONE assistant reply before starting new turn.
                turn.flush_into(&mut messages, &mut truncated_targets, false);

                current_turn_is_compact = is_compact_slash_prompt(&user_text);
                checkpoint_done_in_turn = false;

                let msg_idx = messages.len();
                messages.push(ChatMessage {
                    role: MessageRole::User,
                    timestamp: ts,
                    thinking: None,
                    content: user_text,
                });
                if content_truncated {
                    truncated_targets.push((line_idx, msg_idx, true));
                }
                turn = PendingAssistantTurn::new(true);
            }
        } else if step.source == "SYSTEM"
            && step.step_type == "CHECKPOINT"
            && step.status.eq_ignore_ascii_case("DONE")
        {
            if step.output_tokens > 0 {
                context_tokens = step.output_tokens;
            }
            if current_turn_is_compact {
                checkpoint_done_in_turn = true;
                turn.completed = true;
                if turn.final_answer.is_none() {
                    turn.final_answer = Some((
                        line_idx,
                        COMPACT_CHECKPOINT_DONE_REPLY.to_string(),
                        false,
                        ts,
                    ));
                }
            }
        } else if step.source == "MODEL" && step.step_type == "PLANNER_RESPONSE" {
            if let Some(disp) = resolve_model_slug_to_display(&step.model) {
                detected_model = disp;
            }
            let total_in = step.input_tokens.saturating_add(step.cache_read_tokens);
            if total_in > 0 {
                context_tokens = total_in;
            }
            if step.output_tokens > 0 {
                pending_model_gen = step_epoch.map(|ep| (ep, step.output_tokens));
            }

            let trimmed_thinking = step.thinking.trim();
            if !trimmed_thinking.is_empty() {
                turn.thinking_parts.push(trimmed_thinking.to_string());
            }

            let content = step.content.trim().to_string();
            if step.tool_calls.is_empty() {
                if !content.is_empty() || content_truncated {
                    turn.final_answer = Some((line_idx, content, content_truncated, ts));
                    turn.completed = true;
                }
            } else {
                // Model invoked tools — turn is still actively working! Never emit per-tool reply spam.
                if !checkpoint_done_in_turn {
                    turn.completed = false;
                }
                if !content.is_empty() || content_truncated {
                    turn.fallback_partial = Some((line_idx, content, content_truncated, ts));
                }
            }
        }
    }

    let is_turn_pending = turn.flush_into(&mut messages, &mut truncated_targets, true);

    if !truncated_targets.is_empty() {
        let full_path = path.with_file_name("transcript_full.jsonl");
        if let Ok(full_file) = File::open(full_path) {
            let full_reader = BufReader::new(full_file);
            let mut target_pos = 0usize;
            for (idx, full_line) in full_reader.lines().map_while(Result::ok).enumerate() {
                if target_pos >= truncated_targets.len() {
                    break;
                }
                let (want_line, msg_idx, is_user) = truncated_targets[target_pos];
                if idx == want_line {
                    if let Ok(full_step) = serde_json::from_str::<TranscriptStep>(&full_line) {
                        if is_user {
                            if let Some(m) = extract_model_selection(&full_step.content) {
                                detected_model = m;
                            }
                            let full_req = extract_user_request(&full_step.content);
                            if !full_req.is_empty() {
                                messages[msg_idx].content = full_req;
                            }
                        } else {
                            let full_text = full_step.content.trim().to_string();
                            if !full_text.is_empty() {
                                messages[msg_idx].content = full_text;
                            }
                        }
                    }
                    target_pos += 1;
                }
            }
        }
    }

    if let Some((start_ep, out_tok)) = pending_model_gen.take()
        && let Some((_, mtime)) = stamp
        && let Some(end_ep) = mtime
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs() as i64)
        && out_tok > 0
        && end_ep >= start_ep
        && (end_ep - start_ep) <= 600
    {
        let dt = (end_ep - start_ep).max(1);
        turn_gen_tokens = turn_gen_tokens.saturating_add(out_tok);
        turn_gen_secs = turn_gen_secs.saturating_add(dt);
    }

    let token_speed_tps = if turn_gen_tokens > 0 && turn_gen_secs > 0 {
        Some(turn_gen_tokens as f64 / turn_gen_secs as f64)
    } else {
        last_measured_tps
    };

    if messages.is_empty() && !is_turn_pending {
        messages = fallback_messages_for_session(session);
    }

    SessionTranscript {
        messages,
        model_name: detected_model,
        context_tokens,
        token_speed_tps,
        is_turn_pending,
        stamp,
    }
}

fn fallback_messages_for_session(session: &SessionItem) -> Vec<ChatMessage> {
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

fn extract_user_request(raw: &str) -> String {
    if let Some(start) = raw.find("<USER_REQUEST>") {
        let rest = &raw[start + "<USER_REQUEST>".len()..];
        if let Some(end) = rest.find("</USER_REQUEST>") {
            return rest[..end].trim().to_string();
        }
    }
    raw.trim().to_string()
}

fn extract_model_selection(content: &str) -> Option<String> {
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

fn local_tz_offset_secs() -> i64 {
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

fn parse_ymd_str(ymd: &str) -> Option<(i64, u32, u32)> {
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

/// Normalizes raw transcript model slugs/labels into clean family names for model consumption stats.
pub fn normalize_model_stat_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "未知模型".to_string();
    }
    let discovered = current_discovered_models();
    if let Some(found) = discovered
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(trimmed) || m.label.eq_ignore_ascii_case(trimmed))
    {
        let (fam, _) = split_model_and_tier(&found.label);
        if !fam.is_empty() {
            return fam.to_string();
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("orchestrator") {
        return "Orchestrator".to_string();
    }
    if lower.contains("hydrogen") {
        return "Gemini 4 Hydrogen".to_string();
    }
    if lower.contains("neon") {
        return "Gemini 4 Neon".to_string();
    }
    if lower.contains("carbon") {
        return "Gemini 4 Carbon".to_string();
    }
    if lower.contains("argon") {
        return "Gemini 4 Argon".to_string();
    }
    if lower.contains("3.8-flash") || lower.contains("3.8 flash") {
        return "Gemini 3.8 Flash".to_string();
    }
    if lower.contains("flash") {
        return "Gemini Flash".to_string();
    }
    if lower.contains("opus") {
        return "Claude Opus 5.5".to_string();
    }
    if lower.contains("sonnet") {
        return "Claude Sonnet 5.5".to_string();
    }
    if lower.contains("haiku") {
        return "Claude Haiku".to_string();
    }
    if lower.contains("gpt-oss") || lower.contains("120b") {
        return "GPT-OSS 120B".to_string();
    }
    let (fam, _) = split_model_and_tier(trimmed);
    fam.to_string()
}

#[derive(Clone, Default)]
struct CachedTranscriptTokens {
    totals: TokenBucketTotals,
    by_ymd: BTreeMap<String, TokenBucketTotals>,
    by_model: HashMap<String, TokenBucketTotals>,
    by_ymd_model: HashMap<String, HashMap<String, TokenBucketTotals>>,
    last_ymd: String,
}

type TokenCacheMap = HashMap<PathBuf, (TranscriptStamp, CachedTranscriptTokens)>;
static SESSION_TOKEN_CACHE: OnceLock<Mutex<TokenCacheMap>> = OnceLock::new();

fn load_cached_transcript_tokens(path: &Path) -> Option<CachedTranscriptTokens> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let stamp: TranscriptStamp = (meta.len(), modified);

    let cache = SESSION_TOKEN_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some((cached_stamp, cached)) = guard.get(path)
        && *cached_stamp == stamp
    {
        return Some(cached.clone());
    }

    let file = File::open(path).ok()?;
    let mut cached = CachedTranscriptTokens::default();
    let mut active_model = String::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(step) = serde_json::from_str::<TranscriptStep>(&line) else {
            continue;
        };
        if !step.content.is_empty()
            && let Some(m) = extract_model_selection(&step.content)
        {
            active_model = m;
        }
        if step.input_tokens == 0 && step.cache_read_tokens == 0 && step.output_tokens == 0 {
            continue;
        }
        let step_model = if !step.model.trim().is_empty() {
            step.model.trim()
        } else {
            active_model.as_str()
        };
        let norm_model = normalize_model_stat_name(step_model);
        let step_tot = TokenBucketTotals {
            input_tokens: step.input_tokens,
            cache_read_tokens: step.cache_read_tokens,
            output_tokens: step.output_tokens,
            step_count: 1,
            cost_nanodollars: estimate_step_cost_nanodollars(
                step_model,
                step.input_tokens,
                step.cache_read_tokens,
                step.output_tokens,
            ),
        };
        cached.totals.add_assign(&step_tot);
        cached
            .by_model
            .entry(norm_model.clone())
            .or_default()
            .add_assign(&step_tot);

        let local_dt = format_iso_local_datetime(&step.created_at);
        if local_dt.len() >= 10 && local_dt.as_bytes()[4] == b'-' && local_dt.as_bytes()[7] == b'-'
        {
            let ymd = local_dt[..10].to_string();
            cached
                .by_ymd
                .entry(ymd.clone())
                .or_default()
                .add_assign(&step_tot);
            cached
                .by_ymd_model
                .entry(ymd.clone())
                .or_default()
                .entry(norm_model)
                .or_default()
                .add_assign(&step_tot);
            if ymd > cached.last_ymd {
                cached.last_ymd = ymd;
            }
        }
    }

    if let Ok(mut guard) = cache.lock() {
        guard.insert(path.to_path_buf(), (stamp, cached.clone()));
    }
    Some(cached)
}

#[derive(Clone, Default)]
struct CachedTokenLedgerState {
    brain_dir_stamp: Option<TranscriptStamp>,
    db_stamp: Option<TranscriptStamp>,
    brain_ids: BTreeSet<String>,
    parent_map: HashMap<String, String>,
    hidden_companion_ids: HashSet<String>,
    last_key: Option<(Vec<String>, Option<String>, String, String)>,
    transcript_stamps: HashMap<String, Option<TranscriptStamp>>,
    summary: TokenUsageSummary,
}

fn token_ledger_cache() -> &'static Mutex<HashMap<PathBuf, CachedTokenLedgerState>> {
    static LEDGER: OnceLock<Mutex<HashMap<PathBuf, CachedTokenLedgerState>>> = OnceLock::new();
    LEDGER.get_or_init(|| Mutex::new(HashMap::new()))
}

fn path_stamp(path: &Path) -> Option<TranscriptStamp> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    Some((meta.len(), modified))
}

/// Aggregates total, today, 7-day, current-session, and ranked per-session token usage from `transcript.jsonl` files,
/// rolling subagent sessions (via SQLite `parent_conversation_id`) up into their parent root session.
pub fn collect_token_usage_summary_in_dir(
    cli_dir: &Path,
    sessions: &[SessionItem],
    active_session_id: Option<&str>,
    today_ymd: &str,
    cutoff_7d_ymd: &str,
) -> TokenUsageSummary {
    let brain_dir = cli_dir.join("brain");
    let db_path = cli_dir.join("conversation_summaries.db");
    let brain_dir_stamp = path_stamp(&brain_dir);
    let db_stamp = path_stamp(&db_path);
    let mut session_ids: Vec<String> = sessions.iter().map(|s| s.id.clone()).collect();
    session_ids.sort();
    session_ids.dedup();
    let req_key = (
        session_ids.clone(),
        active_session_id.map(str::to_string),
        today_ymd.to_string(),
        cutoff_7d_ymd.to_string(),
    );

    let mut prev_state = token_ledger_cache()
        .lock()
        .ok()
        .and_then(|guard| guard.get(cli_dir).cloned())
        .unwrap_or_default();

    let brain_unchanged =
        prev_state.brain_dir_stamp == brain_dir_stamp && brain_dir_stamp.is_some();
    if !brain_unchanged {
        let mut scanned = BTreeSet::new();
        if let Ok(rd) = fs::read_dir(&brain_dir) {
            for entry in rd.flatten() {
                if entry.path().is_dir()
                    && let Some(sid) = entry.file_name().to_str()
                    && !sid.starts_with('.')
                {
                    scanned.insert(sid.to_string());
                }
            }
        }
        prev_state.brain_ids = scanned;
        prev_state.brain_dir_stamp = brain_dir_stamp;
    }

    let mut seen_ids: BTreeSet<String> = prev_state.brain_ids.clone();
    for sid in &session_ids {
        seen_ids.insert(sid.clone());
    }

    let db_unchanged = prev_state.db_stamp == db_stamp;
    if !db_unchanged {
        prev_state.parent_map.clear();
        prev_state.hidden_companion_ids.clear();
        if db_path.is_file()
            && let Ok(conn) = Connection::open_with_flags(
                &db_path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
        {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT conversation_id, COALESCE(parent_conversation_id, '')
                 FROM conversation_summaries
                 WHERE parent_conversation_id IS NOT NULL AND parent_conversation_id != ''",
            ) && let Ok(rows) = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            }) {
                for (cid, parent) in rows.flatten() {
                    if !cid.is_empty() && !parent.is_empty() {
                        prev_state.parent_map.insert(cid, parent);
                    }
                }
            }
            let (dynamic_agent, _) = resolve_companion_agent_identity();
            if let Ok(mut stmt) = conn.prepare(
                "SELECT conversation_id
                 FROM conversation_summaries
                 WHERE agent_name = ?1
                    OR agent_name = ?2
                    OR workspace_uris LIKE '%ratatui-anticli-companion%'",
            ) && let Ok(rows) = stmt
                .query_map(params![COMPANION_AGENT_NAME, dynamic_agent], |row| {
                    row.get::<_, String>(0)
                })
            {
                for cid in rows.flatten() {
                    if !cid.is_empty() {
                        prev_state.hidden_companion_ids.insert(cid);
                    }
                }
            }
        }
        prev_state.db_stamp = db_stamp;
    }

    let mut stamps_changed = !brain_unchanged
        || !db_unchanged
        || prev_state.last_key.as_ref() != Some(&req_key)
        || prev_state.transcript_stamps.len() != seen_ids.len();
    let mut fresh_stamps: HashMap<String, Option<TranscriptStamp>> =
        HashMap::with_capacity(seen_ids.len());
    for sid in &seen_ids {
        if prev_state.hidden_companion_ids.contains(sid) {
            fresh_stamps.insert(sid.clone(), None);
            continue;
        }
        let st = path_stamp(&transcript_path_in_dir(cli_dir, sid));
        if !stamps_changed && prev_state.transcript_stamps.get(sid) != Some(&st) {
            stamps_changed = true;
        }
        fresh_stamps.insert(sid.clone(), st);
    }
    if !stamps_changed {
        return prev_state.summary;
    }

    let mut summary = TokenUsageSummary::default();
    let parent_map = &prev_state.parent_map;
    let hidden_companion_ids = &prev_state.hidden_companion_ids;

    let resolve_owner = |sid: &str| -> String {
        let mut cur = sid.to_string();
        for _ in 0..8 {
            let Some(parent) = parent_map.get(&cur) else {
                break;
            };
            if parent.is_empty() || parent == &cur {
                break;
            }
            cur = parent.clone();
        }
        cur
    };

    let mut per_session_map: HashMap<String, (TokenBucketTotals, String)> = HashMap::new();
    let mut today_session_map: HashMap<String, TokenBucketTotals> = HashMap::new();
    let mut all_model_map: HashMap<String, TokenBucketTotals> = HashMap::new();
    let mut today_model_map: HashMap<String, TokenBucketTotals> = HashMap::new();
    let mut current_model_map: HashMap<String, TokenBucketTotals> = HashMap::new();

    for sid in &seen_ids {
        if hidden_companion_ids.contains(sid) {
            continue;
        }
        let path = transcript_path_in_dir(cli_dir, sid);
        let Some(cached) = load_cached_transcript_tokens(&path) else {
            continue;
        };
        if cached.totals.total() == 0 {
            continue;
        }
        summary.all_time.add_assign(&cached.totals);
        for (model, bucket) in &cached.by_model {
            all_model_map
                .entry(model.clone())
                .or_default()
                .add_assign(bucket);
        }
        let owner_sid = resolve_owner(sid);
        for (ymd, bucket) in &cached.by_ymd {
            *summary.daily_totals.entry(ymd.clone()).or_insert(0) += bucket.total();
            if ymd == today_ymd {
                summary.today.add_assign(bucket);
                today_session_map
                    .entry(owner_sid.clone())
                    .or_default()
                    .add_assign(bucket);
            }
            if !cutoff_7d_ymd.is_empty() && ymd.as_str() >= cutoff_7d_ymd {
                summary.last_7d.add_assign(bucket);
            }
        }
        if let Some(today_models) = cached.by_ymd_model.get(today_ymd) {
            for (model, bucket) in today_models {
                today_model_map
                    .entry(model.clone())
                    .or_default()
                    .add_assign(bucket);
            }
        }
        if active_session_id == Some(owner_sid.as_str()) {
            summary.current_session.add_assign(&cached.totals);
            for (model, bucket) in &cached.by_model {
                current_model_map
                    .entry(model.clone())
                    .or_default()
                    .add_assign(bucket);
            }
        }
        let entry = per_session_map
            .entry(owner_sid)
            .or_insert_with(|| (TokenBucketTotals::default(), String::new()));
        entry.0.add_assign(&cached.totals);
        if cached.last_ymd > entry.1 {
            entry.1 = cached.last_ymd;
        }
    }

    let sort_models = |map: HashMap<String, TokenBucketTotals>| -> Vec<ModelTokenSummary> {
        let mut out: Vec<ModelTokenSummary> = map
            .into_iter()
            .filter(|(_, t)| t.total() > 0)
            .map(|(model, totals)| ModelTokenSummary { model, totals })
            .collect();
        out.sort_by(|a, b| {
            b.totals
                .total()
                .cmp(&a.totals.total())
                .then_with(|| a.model.cmp(&b.model))
        });
        out
    };
    summary.all_time_by_model = sort_models(all_model_map);
    summary.today_by_model = sort_models(today_model_map);
    summary.current_session_by_model = sort_models(current_model_map);

    summary.today_per_session = today_session_map
        .into_iter()
        .filter(|(_, t)| t.total() > 0)
        .map(|(session_id, totals)| SessionTokenSummary {
            session_id,
            totals,
            last_active_ymd: today_ymd.to_string(),
        })
        .collect();
    summary.today_per_session.sort_by(|a, b| {
        b.totals
            .total()
            .cmp(&a.totals.total())
            .then_with(|| a.session_id.cmp(&b.session_id))
    });

    summary.per_session = per_session_map
        .into_iter()
        .map(
            |(session_id, (totals, last_active_ymd))| SessionTokenSummary {
                session_id,
                totals,
                last_active_ymd,
            },
        )
        .collect();

    summary.per_session.sort_by(|a, b| {
        b.totals
            .total()
            .cmp(&a.totals.total())
            .then_with(|| b.last_active_ymd.cmp(&a.last_active_ymd))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    summary.session_count = summary.per_session.len();

    prev_state.last_key = Some(req_key);
    prev_state.transcript_stamps = fresh_stamps;
    prev_state.summary = summary.clone();
    if let Ok(mut guard) = token_ledger_cache().lock() {
        guard.insert(cli_dir.to_path_buf(), prev_state);
    }
    summary
}

pub fn collect_token_usage_summary(
    sessions: &[SessionItem],
    active_session_id: Option<&str>,
) -> TokenUsageSummary {
    let Some(cli_dir) = antigravity_cli_dir() else {
        return TokenUsageSummary::default();
    };
    let today_ymd = today_local_ymd_str();
    let cutoff_7d_ymd = local_ymd_days_ago(6);
    collect_token_usage_summary_in_dir(
        &cli_dir,
        sessions,
        active_session_id,
        &today_ymd,
        &cutoff_7d_ymd,
    )
}

/// Foreign exchange rates relative to 1 CNY (display multiplies by 100.0 for the `¥100` quick panel).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FxRatesSnapshot {
    pub usd: f64,
    pub jpy: f64,
    pub aud: f64,
    pub try_rate: f64,
    pub ars: f64,
    pub updated_epoch_secs: i64,
}

impl FxRatesSnapshot {
    /// Baseline CNY rates used before the first live sync finishes (or when offline).
    pub fn default_baseline() -> Self {
        Self {
            usd: 0.149718,
            jpy: 23.896499,
            aud: 0.222178,
            try_rate: 7.518797,
            ars: 232.012795,
            updated_epoch_secs: 0,
        }
    }

    /// Returns `true` when rates have never been fetched live or exceed `max_age_secs`.
    pub fn is_stale(&self, max_age_secs: i64) -> bool {
        if self.updated_epoch_secs <= 0 {
            return true;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        now.saturating_sub(self.updated_epoch_secs) >= max_age_secs
    }
}

impl Default for FxRatesSnapshot {
    fn default() -> Self {
        Self::default_baseline()
    }
}

fn fx_cache_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|d| d.join("ratatui_fx_cache.json"))
}

pub(crate) fn parse_cny_fx_json(raw: &str, now_epoch: i64) -> Option<FxRatesSnapshot> {
    let val = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    let (map, upper) = if let Some(r) = val.get("rates").and_then(|v| v.as_object()) {
        (r, true)
    } else {
        let r = val.get("cny").and_then(|v| v.as_object())?;
        (r, false)
    };

    let read_rate = |up_key: &str, low_key: &str| -> Option<f64> {
        let k = if upper { up_key } else { low_key };
        let v = map.get(k)?.as_f64()?;
        (v.is_finite() && v > 0.0).then_some(v)
    };

    Some(FxRatesSnapshot {
        usd: read_rate("USD", "usd")?,
        jpy: read_rate("JPY", "jpy")?,
        aud: read_rate("AUD", "aud")?,
        try_rate: read_rate("TRY", "try")?,
        ars: read_rate("ARS", "ars")?,
        updated_epoch_secs: now_epoch,
    })
}

pub(crate) fn load_fx_rates_cache_from_path(path: &Path) -> Option<FxRatesSnapshot> {
    let snap = load_json_opt::<FxRatesSnapshot>(path)?;
    let all_valid = [snap.usd, snap.jpy, snap.aud, snap.try_rate, snap.ars]
        .into_iter()
        .all(|v| v.is_finite() && v > 0.0);
    all_valid.then_some(snap)
}

pub(crate) fn save_fx_rates_cache_to_path(path: &Path, snap: &FxRatesSnapshot) -> io::Result<()> {
    save_json_atomic(path, snap)
}

#[cfg_attr(test, allow(dead_code))]
pub fn load_fx_rates_cache() -> Option<FxRatesSnapshot> {
    let path = fx_cache_path()?;
    load_fx_rates_cache_from_path(&path)
}

#[cfg_attr(test, allow(dead_code))]
pub fn fetch_cny_fx_rates() -> Result<FxRatesSnapshot, String> {
    const ENDPOINTS: &[&str] = &[
        "https://open.er-api.com/v6/latest/CNY",
        "https://cdn.jsdelivr.net/npm/@fawazahmed0/currency-api@latest/v1/currencies/cny.min.json",
    ];
    let now_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let mut last_err = String::from("汇率接口无响应");
    for url in ENDPOINTS {
        match Command::new("curl")
            .args(["-fsSL", "--max-time", "6", url])
            .output()
        {
            Ok(out) if out.status.success() => {
                let body = String::from_utf8_lossy(&out.stdout);
                if let Some(snap) = parse_cny_fx_json(&body, now_epoch) {
                    if let Some(cache) = fx_cache_path() {
                        let _ = save_fx_rates_cache_to_path(&cache, &snap);
                    }
                    return Ok(snap);
                }
                last_err = format!("汇率响应解析失败: {url}");
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                last_err = if err.is_empty() {
                    format!("请求 {url} 失败 (status={})", out.status)
                } else {
                    err
                };
            }
            Err(e) => {
                last_err = format!("启动 curl 失败: {e}");
            }
        }
    }
    Err(last_err)
}

fn format_u64_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// Formats how much foreign currency `¥100` CNY converts into, fitting cleanly inside compact columns.
pub fn format_cny_100_amount(rate_per_cny: f64) -> String {
    if !rate_per_cny.is_finite() || rate_per_cny <= 0.0 {
        return "--".into();
    }
    let val = (rate_per_cny * 100.0).max(0.0);
    if val >= 1_000_000.0 {
        format!("{:.2}M", val / 1_000_000.0)
    } else if val >= 100_000.0 {
        format!("{:.1}k", val / 1_000.0)
    } else if val >= 1_000.0 {
        format_u64_commas(val.round() as u64)
    } else if val >= 100.0 {
        format!("{val:.1}")
    } else {
        format!("{val:.2}")
    }
}

/// Formats how much CNY `100` units of the foreign currency buy (`100.0 / rate_per_cny`), prefixed with `¥`.
pub fn format_foreign_100_to_cny(rate_per_cny: f64) -> String {
    if !rate_per_cny.is_finite() || rate_per_cny <= 0.0 {
        return "--".into();
    }
    let cny = (100.0 / rate_per_cny).max(0.0);
    if cny >= 100_000.0 {
        format!("¥{:.1}k", cny / 1_000.0)
    } else if cny >= 1_000.0 {
        format!("¥{}", format_u64_commas(cny.round() as u64))
    } else if cny >= 100.0 {
        format!("¥{cny:.1}")
    } else if cny >= 1.0 {
        format!("¥{cny:.2}")
    } else if cny >= 0.01 {
        format!("¥{cny:.3}")
    } else {
        format!("¥{cny:.4}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveStepState {
    Done,
    Running,
    Pending,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveChecklistItem {
    pub title: String,
    pub state: LiveStepState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveToolStep {
    pub tool_label: String,
    pub detail: String,
    pub state: LiveStepState,
    pub result_note: Option<String>,
}

/// Real-time execution steps, checklist, and subagent progress parsed passively
/// from local `transcript.jsonl` and read-only SQLite while waiting for the main model.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LiveTurnActivity {
    pub signature: (usize, u64),
    pub local_progress: String,
    pub latest_thinking: String,
    pub latest_commentary: String,
    pub checklist: Vec<LiveChecklistItem>,
    pub tool_steps: Vec<LiveToolStep>,
    pub subagent_notes: Vec<String>,
    pub total_tool_count: usize,
}

fn truncate_chars_with_ellipsis(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let keep: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{keep}…")
}

fn clean_step_text_field(raw: &str) -> String {
    raw.replace("**", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn unquote_tool_arg(val: Option<&serde_json::Value>) -> String {
    let raw = match val {
        Some(serde_json::Value::String(s)) => s.trim().to_string(),
        Some(serde_json::Value::Number(n)) => return n.to_string(),
        Some(serde_json::Value::Bool(b)) => return b.to_string(),
        _ => return String::new(),
    };
    if let Ok(inner) = serde_json::from_str::<String>(&raw) {
        return inner.trim().to_string();
    }
    raw.trim_matches('"').trim().to_string()
}

fn basename_display(path_str: &str) -> String {
    Path::new(path_str)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(path_str)
        .to_string()
}

fn short_path_display(path_str: &str) -> String {
    let trimmed = path_str.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = Path::new(trimmed)
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    if parts.len() >= 2 {
        format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        basename_display(trimmed)
    }
}

fn parse_update_steps_arg(args: Option<&serde_json::Value>) -> Option<Vec<LiveChecklistItem>> {
    let steps_val = args.and_then(|a| a.get("steps"))?;
    let parsed_val;
    let arr = match steps_val {
        serde_json::Value::Array(items) => items,
        serde_json::Value::String(raw) => {
            let trimmed = raw.trim();
            let unquoted = serde_json::from_str::<String>(trimmed)
                .ok()
                .unwrap_or_else(|| trimmed.to_string());
            parsed_val = serde_json::from_str::<serde_json::Value>(&unquoted).ok()?;
            parsed_val.as_array()?
        }
        _ => return None,
    };

    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .map(clean_step_text_field)
            .unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        let status = item
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let state = match status.as_str() {
            "done" | "completed" => LiveStepState::Done,
            "in_progress" | "running" | "active" => LiveStepState::Running,
            "failed" | "error" => LiveStepState::Failed,
            "skipped" => LiveStepState::Skipped,
            _ => LiveStepState::Pending,
        };
        out.push(LiveChecklistItem { title, state });
    }
    (!out.is_empty()).then_some(out)
}

fn describe_tool_call_cli(tc: &serde_json::Value) -> Option<(String, String)> {
    let name = tc.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
    if name.is_empty() {
        return None;
    }
    let args = tc.get("args");
    let path_str =
        unquote_tool_arg(args.and_then(|a| a.get("Path").or_else(|| a.get("AbsolutePath"))));
    let target_file = unquote_tool_arg(args.and_then(|a| a.get("TargetFile")));

    let pair = match name {
        "read_file" | "view_file" => {
            let p = if !path_str.is_empty() {
                short_path_display(&path_str)
            } else {
                "文件".to_string()
            };
            let start_l = unquote_tool_arg(args.and_then(|a| a.get("StartLine")));
            let end_l = unquote_tool_arg(args.and_then(|a| a.get("EndLine")));
            let detail = match (start_l.is_empty(), end_l.is_empty()) {
                (false, false) => format!("{p} (L{start_l}-L{end_l})"),
                (false, true) => format!("{p} (L{start_l}+)"),
                _ => p,
            };
            ("Read".to_string(), detail)
        }
        "edit_file" | "replace_file_content" | "multi_replace_file_content" => {
            let raw_p = if !path_str.is_empty() {
                path_str
            } else {
                target_file
            };
            let p = if raw_p.is_empty() {
                "代码文件".to_string()
            } else {
                short_path_display(&raw_p)
            };
            ("Edit".to_string(), p)
        }
        "write_file" | "write_to_file" => {
            let raw_p = if !path_str.is_empty() {
                path_str
            } else {
                target_file
            };
            let p = if raw_p.is_empty() {
                "新文件".to_string()
            } else {
                short_path_display(&raw_p)
            };
            ("Write".to_string(), p)
        }
        "run_command" => {
            let summary = unquote_tool_arg(args.and_then(|a| a.get("toolSummary")));
            let detail = if !summary.is_empty() {
                truncate_chars_with_ellipsis(&summary, 36)
            } else {
                let cmd_line = unquote_tool_arg(args.and_then(|a| a.get("CommandLine")));
                if cmd_line.is_empty() {
                    "终端命令".to_string()
                } else {
                    truncate_chars_with_ellipsis(&cmd_line, 36)
                }
            };
            ("Bash".to_string(), detail)
        }
        "grep_search" => {
            let query = unquote_tool_arg(args.and_then(|a| a.get("Query")));
            let spath = unquote_tool_arg(args.and_then(|a| a.get("SearchPath")));
            let detail = if !query.is_empty() && !spath.is_empty() {
                format!(
                    "{} @ {}",
                    truncate_chars_with_ellipsis(&query, 20),
                    basename_display(&spath)
                )
            } else if !query.is_empty() {
                truncate_chars_with_ellipsis(&query, 32)
            } else {
                short_path_display(&spath)
            };
            ("Grep".to_string(), detail)
        }
        "find_by_name" => {
            let pat = unquote_tool_arg(args.and_then(|a| a.get("Pattern")));
            let dir = unquote_tool_arg(args.and_then(|a| a.get("SearchDirectory")));
            let detail = if !pat.is_empty() && !dir.is_empty() {
                format!(
                    "{} @ {}",
                    truncate_chars_with_ellipsis(&pat, 20),
                    basename_display(&dir)
                )
            } else if !pat.is_empty() {
                truncate_chars_with_ellipsis(&pat, 32)
            } else {
                short_path_display(&dir)
            };
            ("Find".to_string(), detail)
        }
        "list_dir" => {
            let dir = unquote_tool_arg(args.and_then(|a| a.get("DirectoryPath")));
            let detail = if dir.is_empty() {
                "目录".to_string()
            } else {
                short_path_display(&dir)
            };
            ("List".to_string(), detail)
        }
        "search_web" => {
            let q = unquote_tool_arg(args.and_then(|a| a.get("query")));
            ("Web".to_string(), truncate_chars_with_ellipsis(&q, 32))
        }
        "invoke_subagent" => {
            let role = unquote_tool_arg(args.and_then(|a| a.get("Role")));
            let kind = unquote_tool_arg(args.and_then(|a| a.get("TypeName")));
            let detail = match (role.is_empty(), kind.is_empty()) {
                (false, false) => format!("{role} ({kind})"),
                (false, true) => role,
                (true, false) => kind,
                (true, true) => "子智能体".to_string(),
            };
            (
                "Agent".to_string(),
                truncate_chars_with_ellipsis(&detail, 34),
            )
        }
        "manage_task" => {
            let act = unquote_tool_arg(args.and_then(|a| a.get("Action")));
            ("Task".to_string(), act)
        }
        "manage_subagents" => {
            let act = unquote_tool_arg(args.and_then(|a| a.get("Action")));
            ("Agent".to_string(), format!("manage:{act}"))
        }
        "send_message" => {
            let rec = unquote_tool_arg(args.and_then(|a| a.get("Recipient")));
            (
                "Agent".to_string(),
                if rec.is_empty() {
                    "发送协同消息".to_string()
                } else {
                    format!("msg -> {}", truncate_chars_with_ellipsis(&rec, 20))
                },
            )
        }
        "exit_plan_mode" => ("Plan".to_string(), "完成规划，切换执行阶段".to_string()),
        "enter_plan_mode" => ("Plan".to_string(), "进入方案评审模式".to_string()),
        "ask_question" => {
            let first_q = args
                .and_then(|a| a.get("questions"))
                .and_then(|q| match q {
                    serde_json::Value::Array(arr) => arr.first().cloned(),
                    serde_json::Value::String(s) => {
                        serde_json::from_str::<Vec<serde_json::Value>>(s)
                            .ok()
                            .and_then(|v| v.into_iter().next())
                    }
                    _ => None,
                })
                .and_then(|item| {
                    item.get("question")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| "等待用户选择".to_string());
            (
                "Ask".to_string(),
                truncate_chars_with_ellipsis(&first_q, 34),
            )
        }
        "call_mcp_tool" => {
            let srv = unquote_tool_arg(args.and_then(|a| a.get("ServerName")));
            let tool = unquote_tool_arg(args.and_then(|a| a.get("ToolName")));
            let detail = match (srv.is_empty(), tool.is_empty()) {
                (false, false) => format!("{srv}/{tool}"),
                (true, false) => tool,
                _ => "MCP 工具".to_string(),
            };
            ("MCP".to_string(), truncate_chars_with_ellipsis(&detail, 34))
        }
        _ => {
            let fallback_arg = args
                .and_then(|a| a.as_object())
                .and_then(|map| {
                    map.values()
                        .map(|v| unquote_tool_arg(Some(v)))
                        .find(|s| !s.is_empty())
                })
                .unwrap_or_default();
            (
                name.to_string(),
                truncate_chars_with_ellipsis(&fallback_arg, 32),
            )
        }
    };
    Some(pair)
}

fn summarize_tool_result_step(status: &str, content: &str) -> (LiveStepState, Option<String>) {
    let st_upper = status.trim().to_ascii_uppercase();
    let running_bg = content.contains("Tool is running as a background task");
    if running_bg || matches!(st_upper.as_str(), "RUNNING" | "PENDING" | "ACTIVE") {
        let note = running_bg.then(|| "后台运行中".to_string());
        return (LiveStepState::Running, note);
    }
    if content.contains(RATATUI_ASK_ANSWER_PREFIX) {
        let note = if content.contains("cancelled") {
            "已跳过"
        } else {
            "已提交选择"
        };
        return (LiveStepState::Done, Some(note.to_string()));
    }
    if matches!(st_upper.as_str(), "ERROR" | "FAILED" | "CANCELLED") {
        return (LiveStepState::Failed, Some("失败".to_string()));
    }

    if let Some(pos) = content.find("Command exited with code ") {
        let rest = &content[pos + "Command exited with code ".len()..];
        let code_str: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-')
            .collect();
        if let Ok(code) = code_str.parse::<i32>() {
            if code != 0 {
                return (LiveStepState::Failed, Some(format!("exit {code}")));
            }
            return (LiveStepState::Done, Some("exit 0".to_string()));
        }
    }
    if content.contains("Made ") && content.contains(" replacement") {
        return (LiveStepState::Done, Some("已替换".to_string()));
    }
    if content.starts_with("Error:") || content.contains("\nError:") {
        return (LiveStepState::Failed, Some("错误".to_string()));
    }
    (LiveStepState::Done, None)
}

#[derive(Clone, Default)]
struct TranscriptTailCursor {
    file_id: (u64, u64),
    byte_offset: u64,
    line_count: usize,
    checklist: Vec<LiveChecklistItem>,
    tool_steps: Vec<LiveToolStep>,
    pending_tool_indices: VecDeque<Option<usize>>,
    latest_thinking: String,
    latest_commentary: String,
}

impl TranscriptTailCursor {
    fn reset(&mut self, file_id: (u64, u64)) {
        *self = Self {
            file_id,
            ..Self::default()
        };
    }

    fn ingest_step(&mut self, step: &TranscriptStep) {
        if step.source == "USER_EXPLICIT" && step.step_type == "USER_INPUT" {
            self.checklist.clear();
            self.tool_steps.clear();
            self.pending_tool_indices.clear();
            self.latest_thinking.clear();
            self.latest_commentary.clear();
            return;
        }
        if step.source == "SYSTEM" && step.step_type == "CHECKPOINT" {
            self.tool_steps.push(LiveToolStep {
                tool_label: "Checkpoint".to_string(),
                detail: "上下文压缩检查点".to_string(),
                state: LiveStepState::Done,
                result_note: None,
            });
        } else if step.source == "MODEL" && step.step_type == "PLANNER_RESPONSE" {
            let tk = step.thinking.trim();
            if !tk.is_empty() {
                self.latest_thinking =
                    clean_step_text_field(&truncate_chars_with_ellipsis(tk, 160));
            }
            let body = step.content.trim();
            if !body.is_empty() && !step.tool_calls.is_empty() {
                let first_line = body
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("");
                if !first_line.is_empty() {
                    self.latest_commentary =
                        clean_step_text_field(&truncate_chars_with_ellipsis(first_line, 140));
                }
            }
            for tc in &step.tool_calls {
                let name = tc.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
                if name == "update_steps" {
                    if let Some(items) = parse_update_steps_arg(tc.get("args")) {
                        self.checklist = items;
                    }
                    self.pending_tool_indices.push_back(None);
                } else if let Some((tool_label, detail)) = describe_tool_call_cli(tc) {
                    let idx = self.tool_steps.len();
                    self.tool_steps.push(LiveToolStep {
                        tool_label,
                        detail,
                        state: LiveStepState::Running,
                        result_note: None,
                    });
                    self.pending_tool_indices.push_back(Some(idx));
                }
            }
        } else if step.source == "MODEL" && step.step_type == "GENERIC" {
            let (st, note) = summarize_tool_result_step(&step.status, &step.content);
            if let Some(Some(idx)) = self.pending_tool_indices.pop_front()
                && let Some(target) = self.tool_steps.get_mut(idx)
            {
                target.state = st;
                target.result_note = note;
            }
        }
    }
}

fn transcript_tail_cache() -> &'static Mutex<HashMap<PathBuf, TranscriptTailCursor>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, TranscriptTailCursor>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn file_dev_ino(meta: &fs::Metadata) -> (u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        (0, 0)
    }
}

struct CachedReadOnlyDb {
    path: PathBuf,
    file_id: (u64, u64),
    conn: Connection,
}

fn with_cached_readonly_sqlite<R>(db_path: &Path, f: impl FnOnce(&Connection) -> R) -> Option<R> {
    static DB_CACHE: OnceLock<Mutex<Option<CachedReadOnlyDb>>> = OnceLock::new();
    let meta = fs::metadata(db_path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let fid = file_dev_ino(&meta);
    let cache = DB_CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let needs_open = !matches!(
        guard.as_ref(),
        Some(c) if c.path == db_path && c.file_id == fid
    );
    if needs_open {
        let conn = Connection::open_with_flags(
            db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .ok()?;
        *guard = Some(CachedReadOnlyDb {
            path: db_path.to_path_buf(),
            file_id: fid,
            conn,
        });
    }
    guard.as_ref().map(|c| f(&c.conn))
}

/// Reads the live transcript and child subagent steps under `cli_dir` passively
/// using an incremental `(dev, ino, byte_offset)` tailer and persistent read-only SQLite connection.
pub(crate) fn extract_live_turn_activity_in_dir(
    cli_dir: &Path,
    session_id: &str,
    _user_prompt: &str,
    _exec_mode: ExecutionMode,
    elapsed_secs: u64,
) -> LiveTurnActivity {
    let tpath = transcript_path_in_dir(cli_dir, session_id);
    let cursor = if let Ok(meta) = fs::metadata(&tpath) {
        let file_len = meta.len();
        let fid = file_dev_ino(&meta);
        let mut cache_guard = transcript_tail_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = cache_guard.entry(tpath.clone()).or_default();
        if entry.file_id != fid || file_len < entry.byte_offset {
            entry.reset(fid);
        }
        if file_len > entry.byte_offset
            && let Ok(mut file) = File::open(&tpath)
            && file.seek(SeekFrom::Start(entry.byte_offset)).is_ok()
        {
            let mut reader = BufReader::new(file);
            let mut line_buf = String::new();
            loop {
                line_buf.clear();
                let bytes_read = match reader.read_line(&mut line_buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let ends_newline = line_buf.ends_with('\n');
                let trimmed = line_buf.trim();
                if trimmed.is_empty() {
                    if ends_newline {
                        entry.byte_offset += bytes_read as u64;
                    }
                    continue;
                }
                match serde_json::from_str::<TranscriptStep>(trimmed) {
                    Ok(step) => {
                        entry.byte_offset += bytes_read as u64;
                        entry.line_count += 1;
                        entry.ingest_step(&step);
                    }
                    Err(_) if ends_newline => {
                        entry.byte_offset += bytes_read as u64;
                        entry.line_count += 1;
                    }
                    Err(_) => {
                        // Incomplete mid-write trailing line without newline: retry next poll.
                        break;
                    }
                }
            }
        }
        entry.clone()
    } else {
        if let Ok(mut cache_guard) = transcript_tail_cache().lock() {
            cache_guard.remove(&tpath);
        }
        TranscriptTailCursor::default()
    };

    let line_count = cursor.line_count;
    let checklist = cursor.checklist;
    let total_tool_count = cursor.tool_steps.len();
    let mut tool_steps = cursor.tool_steps;
    if tool_steps.len() > 8 {
        let keep_from = tool_steps.len() - 8;
        tool_steps.drain(..keep_from);
    }
    let latest_thinking = cursor.latest_thinking;
    let latest_commentary = cursor.latest_commentary;

    let mut subagent_steps: u64 = 0;
    let mut subagent_notes: Vec<String> = Vec::new();
    let db_path = cli_dir.join("conversation_summaries.db");
    if !session_id.is_empty() {
        let _ = with_cached_readonly_sqlite(&db_path, |conn| {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT COALESCE(agent_name, ''), COALESCE(step_count, 0)
                 FROM conversation_summaries
                 WHERE parent_conversation_id = ?1
                 ORDER BY last_modified_time DESC",
            ) && let Ok(rows) = stmt.query_map(params![session_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            }) {
                for (agent_name, steps) in rows.flatten() {
                    let sc = steps.max(0) as u64;
                    subagent_steps = subagent_steps.saturating_add(sc);
                    if subagent_notes.len() < 3 && sc > 0 {
                        let lbl = if agent_name.trim().is_empty() {
                            "子智能体"
                        } else {
                            agent_name.trim()
                        };
                        subagent_notes.push(format!("{lbl}({sc}步)"));
                    }
                }
            }
        });
    }

    let local_progress = if let Some(last_step) = tool_steps.last() {
        let mut msg = if last_step.detail.is_empty() {
            last_step.tool_label.clone()
        } else {
            format!("{} {}", last_step.tool_label, last_step.detail)
        };
        if subagent_steps > 0 {
            msg.push_str(&format!("（子智能体已推进 {subagent_steps} 步）"));
        }
        msg
    } else if !latest_thinking.is_empty() {
        format!(
            "已进入深度思考：{}",
            truncate_chars_with_ellipsis(&latest_thinking, 36)
        )
    } else {
        format!("已接收请求，正在组织推演思路（已等待 {elapsed_secs}s）…")
    };

    LiveTurnActivity {
        signature: (line_count, subagent_steps),
        local_progress,
        latest_thinking,
        latest_commentary,
        checklist,
        tool_steps,
        subagent_notes,
        total_tool_count,
    }
}

pub fn extract_live_turn_activity(
    session_id: &str,
    user_prompt: &str,
    exec_mode: ExecutionMode,
    elapsed_secs: u64,
) -> LiveTurnActivity {
    let Some(cli_dir) = antigravity_cli_dir() else {
        return LiveTurnActivity::default();
    };
    extract_live_turn_activity_in_dir(&cli_dir, session_id, user_prompt, exec_mode, elapsed_secs)
}

fn extract_html_comment_tag(content: &str, key: &str) -> Option<String> {
    let mut rest = content;
    while let Some(start) = rest.find("<!--") {
        let after_start = &rest[start + 4..];
        let Some(end) = after_start.find("-->") else {
            break;
        };
        let comment = after_start[..end].trim();
        let lower = comment.to_ascii_lowercase();
        if let Some(prefix_len) = lower
            .strip_prefix(key)
            .and_then(|s| s.trim_start().strip_prefix(':'))
            .map(|after_colon| comment.len() - after_colon.len())
        {
            let val = clean_step_text_field(&comment[prefix_len..]);
            if !val.is_empty() {
                return Some(val);
            }
        }
        rest = &after_start[end + 3..];
    }
    None
}

fn parse_companion_identity_from_markdown(content: &str, fallback_stem: &str) -> (String, String) {
    let mut agent_slug: Option<String> = None;
    let normalized = content.replace("\r\n", "\n");
    if let Some(after_open) = normalized.strip_prefix("---\n")
        && let Some(end_fm) = after_open.find("\n---")
    {
        for line in after_open[..end_fm].lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("name:") {
                let name = strip_yaml_quotes(rest).trim();
                if !name.is_empty() {
                    agent_slug = Some(name.to_string());
                    break;
                }
            }
        }
    }

    let resolved_slug = agent_slug
        .or_else(|| (!fallback_stem.trim().is_empty()).then(|| fallback_stem.trim().to_string()))
        .unwrap_or_else(|| COMPANION_AGENT_NAME.to_string());

    let nickname = extract_html_comment_tag(&normalized, "nickname")
        .or_else(|| extract_html_comment_tag(&normalized, "name"));
    let display_name = match nickname {
        Some(n) => n,
        None if resolved_slug != COMPANION_AGENT_NAME => resolved_slug.clone(),
        None => "子Agent实况".to_string(),
    };

    (resolved_slug, display_name)
}

/// Scans `agents_dir/*.md` to resolve the companion subagent's `(cli_agent_slug, ui_display_name)`.
pub(crate) fn resolve_companion_agent_identity_in_dir(agents_dir: &Path) -> (String, String) {
    let mut candidates: Vec<PathBuf> = fs::read_dir(agents_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        })
        .collect();
    candidates.sort();

    if let Some(path) = candidates.first()
        && let Ok(content) = fs::read_to_string(path)
    {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        return parse_companion_identity_from_markdown(&content, stem);
    }

    (COMPANION_AGENT_NAME.to_string(), "子Agent实况".to_string())
}

/// Resolves `(cli_agent_slug, ui_display_name)` from `~/.gemini/config/plugins/ratatui-companion/agents/*.md`.
pub fn resolve_companion_agent_identity() -> (String, String) {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return (COMPANION_AGENT_NAME.to_string(), "子Agent实况".to_string());
    };
    let agents_dir = home.join(".gemini/config/plugins/ratatui-companion/agents");
    resolve_companion_agent_identity_in_dir(&agents_dir)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledSkillInfo {
    pub name: String,
    pub description: String,
}

fn strip_yaml_quotes(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

/// Parses optional `--- ... ---` YAML frontmatter at the top of a `SKILL.md` file without truncating description.
fn parse_skill_frontmatter_raw(dir_name: &str, raw: &str) -> (String, String) {
    let clean_raw = raw.trim_start_matches('\u{feff}');
    let mut lines = clean_raw.lines();
    let mut name = String::new();
    let mut description = String::new();

    if lines.next().is_some_and(|l| l.trim() == "---") {
        let mut collecting_desc = false;
        let mut desc_parts: Vec<String> = Vec::new();
        for line in lines {
            let trimmed = line.trim();
            if trimmed == "---" {
                break;
            }
            if collecting_desc {
                if line.starts_with(' ') || line.starts_with('\t') || trimmed.is_empty() {
                    if !trimmed.is_empty() {
                        desc_parts.push(trimmed.to_string());
                    }
                    continue;
                }
                collecting_desc = false;
            }

            if let Some((raw_key, raw_val)) = trimmed.split_once(':') {
                let key = raw_key.trim().to_ascii_lowercase();
                let val = raw_val.trim();
                match key.as_str() {
                    "name" => {
                        let parsed = strip_yaml_quotes(val).trim();
                        if !parsed.is_empty() {
                            name = parsed.to_string();
                        }
                    }
                    "description" => {
                        if matches!(val, "" | ">" | ">-" | "|" | "|-") {
                            collecting_desc = true;
                            desc_parts.clear();
                        } else {
                            let parsed = strip_yaml_quotes(val).trim();
                            if !parsed.is_empty() {
                                desc_parts = vec![parsed.to_string()];
                                collecting_desc = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        description = desc_parts
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
    }

    if name.is_empty() {
        name = dir_name.to_string();
    }
    if description.is_empty() {
        description = format!("调用技能 `{name}`");
    }

    (name, description)
}

/// Parses optional `--- ... ---` YAML frontmatter at the top of a `SKILL.md` file.
pub fn parse_skill_frontmatter(dir_name: &str, raw: &str) -> InstalledSkillInfo {
    let (name, mut description) = parse_skill_frontmatter_raw(dir_name, raw);
    description = crate::markdown::truncate_display_width(&description, 78);
    InstalledSkillInfo { name, description }
}

/// Discovers installed skills from ordered root directories (earlier roots override later ones).
pub fn discover_installed_skills_from_dirs(skill_roots: &[PathBuf]) -> Vec<InstalledSkillInfo> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<InstalledSkillInfo> = Vec::new();

    for root in skill_roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut subdirs: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if !path.is_dir() {
                    return None;
                }
                let dir_name = entry.file_name().to_string_lossy().to_string();
                if dir_name.starts_with('.') {
                    return None;
                }
                let skill_md = path.join("SKILL.md");
                skill_md.is_file().then_some((dir_name, skill_md))
            })
            .collect();
        subdirs.sort_by_key(|a| a.0.to_ascii_lowercase());

        for (dir_name, skill_md) in subdirs {
            let Ok(file) = File::open(&skill_md) else {
                continue;
            };
            let mut buf = [0u8; 4096];
            let Ok(n) = file.take(4096).read(&mut buf) else {
                continue;
            };
            let raw = String::from_utf8_lossy(&buf[..n]);
            let info = parse_skill_frontmatter(&dir_name, &raw);
            let key = info.name.to_ascii_lowercase();
            if seen.insert(key) {
                out.push(info);
            }
        }
    }

    out.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

/// Discovers workspace and global Antigravity skills (`<ws>/.agents/skills`, `<ws>/.agent/skills`, `~/.gemini/config/skills`).
#[cfg_attr(test, allow(dead_code))]
pub fn discover_installed_skills(workspace_dir: &str) -> Vec<InstalledSkillInfo> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let ws = workspace_dir.trim();
    if !ws.is_empty() && ws != "-" {
        let ws_path = Path::new(ws);
        roots.push(ws_path.join(".agents").join("skills"));
        roots.push(ws_path.join(".agent").join("skills"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join(".gemini/config/skills"));
    }
    discover_installed_skills_from_dirs(&roots)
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

const LOCAL_CUSTOM_SKILL_GROUP: &str = "本地自定义 / 独立技能";

/// Extracts `owner/repo` from GitHub HTTPS/SSH URLs or bare `github.com/owner/repo` refs.
pub fn extract_github_owner_repo(raw_url: &str) -> Option<String> {
    let cleaned = raw_url.trim().trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | '<' | '>' | '[' | ']' | '(' | ')' | ',' | ';' | '.'
        )
    });
    let after_host = if let Some(idx) = cleaned.find("github.com/") {
        &cleaned[idx + "github.com/".len()..]
    } else {
        let idx = cleaned.find("github.com:")?;
        &cleaned[idx + "github.com:".len()..]
    };

    let mut parts = after_host.split(['/', '?', '#', ' ', '\t', '\r', '\n']);
    let owner = parts.next()?.trim();
    let raw_repo = parts.next()?.trim();
    let repo = raw_repo.strip_suffix(".git").unwrap_or(raw_repo);

    let is_valid = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    };
    if is_valid(owner) && is_valid(repo) {
        Some(format!("{owner}/{repo}"))
    } else {
        None
    }
}

/// Reads skill lockfiles (e.g. `~/.agents/.skill-lock.json`) mapping lowercase skill names to `owner/repo`.
fn load_skill_lock_sources(paths: &[PathBuf]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for path in paths {
        let Ok(raw) = fs::read_to_string(path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        let Some(skills_obj) = val.get("skills").and_then(|v| v.as_object()) else {
            continue;
        };
        for (name, entry) in skills_obj {
            let repo = entry
                .get("sourceUrl")
                .and_then(|v| v.as_str())
                .and_then(extract_github_owner_repo)
                .or_else(|| {
                    entry.get("source").and_then(|v| v.as_str()).and_then(|s| {
                        let t = s.trim();
                        if t.contains('/') && !t.contains("://") {
                            Some(t.strip_suffix(".git").unwrap_or(t).to_string())
                        } else {
                            extract_github_owner_repo(t)
                        }
                    })
                });
            if let Some(r) = repo {
                out.entry(name.trim().to_ascii_lowercase()).or_insert(r);
            }
        }
    }
    out
}

fn find_git_remote_repo_in_ancestors(skill_dir: &Path) -> Option<String> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let resolved = fs::canonicalize(skill_dir).unwrap_or_else(|_| skill_dir.to_path_buf());
    let mut cur: Option<&Path> = Some(resolved.as_path());
    for _ in 0..4 {
        let dir = cur?;
        if let Some(h) = &home
            && dir == h.as_path()
        {
            break;
        }
        let git_cfg = dir.join(".git").join("config");
        if git_cfg.is_file()
            && let Ok(raw) = fs::read_to_string(&git_cfg)
        {
            for line in raw.lines() {
                let t = line.trim();
                if let Some((k, v)) = t.split_once('=')
                    && k.trim().eq_ignore_ascii_case("url")
                    && let Some(repo) = extract_github_owner_repo(v)
                {
                    return Some(repo);
                }
            }
        }
        cur = dir.parent();
    }
    None
}

fn find_package_json_repo_in_ancestors(skill_dir: &Path) -> Option<String> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let resolved = fs::canonicalize(skill_dir).unwrap_or_else(|_| skill_dir.to_path_buf());
    let mut cur: Option<&Path> = Some(resolved.as_path());
    for _ in 0..4 {
        let dir = cur?;
        if let Some(h) = &home
            && dir == h.as_path()
        {
            break;
        }
        let pkg_path = dir.join("package.json");
        if pkg_path.is_file()
            && let Ok(raw) = fs::read_to_string(&pkg_path)
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        {
            let repo_opt = val.get("repository").and_then(|r| {
                r.as_str().and_then(extract_github_owner_repo).or_else(|| {
                    r.get("url")
                        .and_then(|u| u.as_str())
                        .and_then(extract_github_owner_repo)
                })
            });
            if let Some(repo) = repo_opt {
                return Some(repo);
            }
        }
        cur = dir.parent();
    }
    None
}

fn detect_third_party_repo_group(
    skill_dir: &Path,
    dir_name: &str,
    skill_name: &str,
    raw_skill_md: &str,
    lock_sources: &HashMap<String, String>,
) -> String {
    // 1. Real .git/config remote up to 3 parent levels (handles symlinked external clones too)
    if let Some(repo) = find_git_remote_repo_in_ancestors(skill_dir) {
        return repo;
    }

    // 2. Lockfile entry (~/.agents/.skill-lock.json / ~/.gemini/.skill-lock.json)
    if let Some(repo) = lock_sources
        .get(&dir_name.to_ascii_lowercase())
        .or_else(|| lock_sources.get(&skill_name.to_ascii_lowercase()))
    {
        return repo.clone();
    }

    // 3. Nearest package.json repository URL (e.g. ~/.local/share/hyperframes/node_modules/hyperframes)
    if let Some(repo) = find_package_json_repo_in_ancestors(skill_dir) {
        return repo;
    }

    // 4. GitHub URLs in SKILL.md / scripts/setup.sh + frontmatter author
    let mut probe_texts = vec![raw_skill_md.to_string()];
    let setup_sh = skill_dir.join("scripts").join("setup.sh");
    if setup_sh.is_file()
        && let Ok(f) = File::open(&setup_sh)
    {
        let mut buf = [0u8; 8192];
        if let Ok(n) = f.take(8192).read(&mut buf) {
            probe_texts.push(String::from_utf8_lossy(&buf[..n]).to_string());
        }
    }
    let dir_lc = dir_name.to_ascii_lowercase();
    let name_lc = skill_name.to_ascii_lowercase();
    let core_token = dir_lc.split('-').next().unwrap_or(&dir_lc);
    for text in &probe_texts {
        let mut search = text.as_str();
        while let Some(pos) = search.find("github.com/") {
            let candidate = search[pos..]
                .split(|c: char| {
                    c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '>' | ',' | ';')
                })
                .next()
                .unwrap_or("");
            if let Some(owner_repo) = extract_github_owner_repo(candidate) {
                let repo_part = owner_repo
                    .split('/')
                    .nth(1)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if repo_part == dir_lc
                    || repo_part == name_lc
                    || (core_token.len() >= 4 && repo_part.contains(core_token))
                    || repo_part.starts_with(&dir_lc)
                    || dir_lc.starts_with(&repo_part)
                {
                    return owner_repo;
                }
            }
            search = &search[pos + "github.com/".len()..];
        }
    }

    for line in raw_skill_md.lines().take(30) {
        let trimmed = line.trim();
        if let Some((k, v)) = trimmed.split_once(':')
            && k.trim().eq_ignore_ascii_case("author")
        {
            let author = strip_yaml_quotes(v).trim();
            if !author.is_empty() {
                return author.to_string();
            }
        }
    }

    // 5. Well-known suite fingerprints for vendor skill bundles installed without .git
    if dir_lc.starts_with("remotion-")
        && (skill_dir.join("agents").join("openai.yaml").is_file()
            || raw_skill_md.contains("remotion.dev"))
    {
        return "remotion-dev/remotion".to_string();
    }
    if skill_dir.join("README.md").is_file()
        && skill_dir.join("references").is_dir()
        && raw_skill_md
            .lines()
            .take(15)
            .any(|l| l.trim() == "version: 0.1.0")
    {
        return "动效与视频技能集 (v0.1.0)".to_string();
    }

    LOCAL_CUSTOM_SKILL_GROUP.to_string()
}

/// Derives a concise external repository/package name from a symlinked skill path.
fn extract_symlink_source_hint(link_path: &Path) -> Option<String> {
    let target = fs::read_link(link_path).ok()?;
    let comps: Vec<String> = target
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    if comps.is_empty() {
        return None;
    }

    let mut raw_hint: Option<String> = None;
    if let Some(nm_idx) = comps.iter().rposition(|c| c == "node_modules") {
        if let Some(pkg) = comps.get(nm_idx + 1) {
            if pkg.starts_with('@')
                && let Some(sub) = comps.get(nm_idx + 2)
            {
                raw_hint = Some(format!("{pkg}/{sub}"));
            } else {
                raw_hint = Some(pkg.clone());
            }
        }
    } else if let Some(skills_idx) = comps.iter().rposition(|c| c == "skills")
        && skills_idx > 0
        && let Some(parent) = comps.get(skills_idx - 1)
        && !matches!(parent.as_str(), "config" | "builtin" | ".gemini")
    {
        raw_hint = Some(parent.clone());
    }

    raw_hint.map(|h| crate::markdown::truncate_display_width(&h, 24))
}

/// Builds candidate skill directories inside a workspace (`<ws>/.agents/skills`, `<ws>/.agent/skills`, `<ws>/.gemini/skills`).
pub fn workspace_skill_dirs(workspace_dir: &str) -> Vec<PathBuf> {
    let ws = workspace_dir.trim();
    if ws.is_empty() || ws == "-" {
        return Vec::new();
    }
    let ws_path = Path::new(ws);
    vec![
        ws_path.join(".agents").join("skills"),
        ws_path.join(".agent").join("skills"),
        ws_path.join(".gemini").join("skills"),
    ]
}

fn scan_skills_root_into(
    root: &Path,
    category: SkillCategory,
    lock_sources: &HashMap<String, String>,
    seen: &mut HashSet<String>,
    out: &mut Vec<CategorizedSkillEntry>,
) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut subdirs: Vec<(String, PathBuf, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let dir_name = entry.file_name().to_string_lossy().to_string();
            if dir_name.starts_with('.') {
                return None;
            }
            let skill_md = path.join("SKILL.md");
            skill_md.is_file().then_some((dir_name, path, skill_md))
        })
        .collect();
    subdirs.sort_by_key(|a| a.0.to_ascii_lowercase());

    for (dir_name, skill_dir, skill_md) in subdirs {
        let Ok(file) = File::open(&skill_md) else {
            continue;
        };
        let mut buf = [0u8; 4096];
        let Ok(n) = file.take(4096).read(&mut buf) else {
            continue;
        };
        let raw = String::from_utf8_lossy(&buf[..n]);
        let (name, full_desc) = parse_skill_frontmatter_raw(&dir_name, &raw);
        let key = name.to_ascii_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let is_symlink = fs::symlink_metadata(&skill_dir)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        let source_hint = if is_symlink {
            extract_symlink_source_hint(&skill_dir)
        } else {
            None
        };
        let repo_group = match category {
            SkillCategory::Builtin => SkillCategory::Builtin.title().to_string(),
            SkillCategory::Workspace => SkillCategory::Workspace.title().to_string(),
            SkillCategory::ThirdParty => {
                detect_third_party_repo_group(&skill_dir, &dir_name, &name, &raw, lock_sources)
            }
        };
        out.push(CategorizedSkillEntry {
            name,
            description: crate::markdown::truncate_display_width(&full_desc, 180),
            category,
            is_symlink,
            source_hint,
            repo_group,
            skill_path: skill_dir,
        });
    }
}

/// Discovers categorized skills from built-in, third-party/user, workspace roots, and lockfiles.
pub fn discover_categorized_skills_from_roots_with_locks(
    builtin_dir: Option<&Path>,
    third_party_dir: Option<&Path>,
    workspace_dirs: &[PathBuf],
    lock_paths: &[PathBuf],
) -> Vec<CategorizedSkillEntry> {
    let lock_sources = load_skill_lock_sources(lock_paths);
    let mut all = Vec::new();
    let specs: [(SkillCategory, Vec<&Path>); 3] = [
        (SkillCategory::Builtin, builtin_dir.into_iter().collect()),
        (
            SkillCategory::ThirdParty,
            third_party_dir.into_iter().collect(),
        ),
        (
            SkillCategory::Workspace,
            workspace_dirs.iter().map(|p| p.as_path()).collect(),
        ),
    ];

    for (cat, roots) in specs {
        let mut seen: HashSet<String> = HashSet::new();
        let mut group: Vec<CategorizedSkillEntry> = Vec::new();
        for root in roots {
            scan_skills_root_into(root, cat, &lock_sources, &mut seen, &mut group);
        }
        group.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.name.cmp(&b.name))
        });
        all.extend(group);
    }
    all
}

/// Discovers categorized skills from built-in, third-party/user, and workspace roots.
#[cfg(test)]
pub fn discover_categorized_skills_from_roots(
    builtin_dir: Option<&Path>,
    third_party_dir: Option<&Path>,
    workspace_dirs: &[PathBuf],
) -> Vec<CategorizedSkillEntry> {
    discover_categorized_skills_from_roots_with_locks(
        builtin_dir,
        third_party_dir,
        workspace_dirs,
        &[],
    )
}

/// Discovers categorized skills for the active user/workspace environment.
#[cfg_attr(test, allow(dead_code))]
pub fn discover_categorized_skills(workspace_dir: &str) -> Vec<CategorizedSkillEntry> {
    let builtin_dir = antigravity_cli_dir().map(|d| d.join("builtin").join("skills"));
    let third_party_dir = antigravity_config_dir().map(|d| d.join("skills"));
    let workspace_dirs = workspace_skill_dirs(workspace_dir);
    let mut lock_paths = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        let h = PathBuf::from(home);
        lock_paths.push(h.join(".agents").join(".skill-lock.json"));
        lock_paths.push(h.join(".gemini").join(".skill-lock.json"));
    }
    discover_categorized_skills_from_roots_with_locks(
        builtin_dir.as_deref(),
        third_party_dir.as_deref(),
        &workspace_dirs,
        &lock_paths,
    )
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

pub fn read_proc_stat_cpu() -> Option<CpuTickSample> {
    let raw = fs::read_to_string("/proc/stat").ok()?;
    parse_proc_stat_cpu(&raw)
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

pub fn read_proc_meminfo() -> Option<MemUsageSnapshot> {
    let raw = fs::read_to_string("/proc/meminfo").ok()?;
    parse_proc_meminfo(&raw)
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

fn format_iso_with_offset(iso: &str, target_offset_secs: i64) -> String {
    let trimmed = iso.trim();
    if let Some(epoch_secs) = parse_iso8601_to_epoch(trimmed) {
        return format_epoch_with_offset(epoch_secs, target_offset_secs);
    }
    trimmed.to_string()
}

fn parse_iso8601_to_epoch(s: &str) -> Option<i64> {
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

fn format_epoch_with_offset(epoch_secs: i64, offset_secs: i64) -> String {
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
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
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
fn civil_from_days(days: i64) -> (i64, u32, u32) {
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

fn fallback_sessions() -> Vec<SessionItem> {
    vec![SessionItem {
        id: "8e2c104e-1108-4994-87ab-e31dbcf96df2".into(),
        title: "ratatui的antigravity项目".into(),
        preview: "本地示例会话（未检测到会话数据库）".into(),
        workspace: "/mnt/mydata/Antigravity".into(),
        updated_at: "刚刚".into(),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_real_db_when_present_or_falls_back() {
        let items = load_sessions_from_default_db();
        assert!(!items.is_empty());
    }

    #[test]
    fn extracts_user_request_and_model_selection() {
        let raw_38 = "<USER_REQUEST>\n测试消息\n</USER_REQUEST>\n<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to Gemini 3.8 Flash (High). No need\n</USER_SETTINGS_CHANGE>";
        assert_eq!(extract_user_request(raw_38), "测试消息");
        assert_eq!(
            extract_model_selection(raw_38).as_deref(),
            Some("Gemini 3.8 Flash (High)")
        );

        let raw_4 = "<USER_REQUEST>\n切换\n</USER_REQUEST>\n<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from Gemini 3.8 Flash (High) to Gemini 4 Hydrogen (High). No need\n</USER_SETTINGS_CHANGE>";
        assert_eq!(
            extract_model_selection(raw_4).as_deref(),
            Some("Gemini 4 Hydrogen (High)")
        );

        // Raw source code mentioning the marker outside <USER_SETTINGS_CHANGE> must NOT match
        let code_snippet =
            r#"let marker = "Model Selection` from "; let rest = s.split(" to ", 1)[1];"#;
        assert_eq!(extract_model_selection(code_snippet), None);
    }

    #[test]
    fn decodes_percent_encoded_workspace_uris() {
        let raw1 = r#"["file:///workspace/%E7%A4%BA%E4%BE%8B%E9%A1%B9%E7%9B%AE"]"#;
        assert_eq!(parse_workspace_uris(raw1), "/workspace/示例项目");

        let raw2 = r#"["file:///workspace/%E5%9B%BE%E5%BD%A2%E5%BC%95%E6%93%8E"]"#;
        assert_eq!(parse_workspace_uris(raw2), "/workspace/图形引擎");
        // Round-trip encode -> decode
        let encoded = encode_workspace_uris_json("/workspace/图形引擎");
        assert_eq!(parse_workspace_uris(&encoded), "/workspace/图形引擎");
    }

    #[test]
    fn model_catalog_groups_multi_tiers_and_resolves_selection() {
        let catalog = build_model_catalog("Gemini 4 Carbon (High)", "Gemini 4 Carbon (Medium)");
        let (fam_idx, tier_indices) = init_picker_selection(&catalog, "Gemini 4 Carbon (High)");
        assert_eq!(catalog[fam_idx].family, "Gemini 4 Carbon");
        assert!(catalog[fam_idx].has_multi_tiers);
        assert_eq!(
            catalog[fam_idx].compose_name(tier_indices[fam_idx]),
            "Gemini 4 Carbon (High)"
        );

        let gpt_oss = catalog
            .iter()
            .find(|c| c.family == "GPT-OSS 120B")
            .expect("GPT-OSS 120B present");
        assert!(!gpt_oss.has_multi_tiers);
        assert_eq!(gpt_oss.compose_name(0), "GPT-OSS 120B (Medium)");
        assert_eq!(
            model_display_to_agy_slug("Gemini 4 Hydrogen (XHigh)").as_deref(),
            Some("gemini-4-hydrogen-xhigh")
        );
        assert_eq!(
            model_display_to_agy_slug("GPT-OSS 120B (Medium)").as_deref(),
            Some("gpt-oss-120b-medium")
        );
    }

    #[test]
    fn formats_iso_timestamps_with_local_date_and_time() {
        let cst = 8 * 3600;
        assert_eq!(
            format_iso_with_offset("2026-11-13T01:19:11Z", cst),
            "2026-11-13 09:19:11"
        );
        // Crosses UTC midnight cleanly into next local date
        assert_eq!(
            format_iso_with_offset("2026-11-12T18:30:05.987654Z", cst),
            "2026-11-13 02:30:05"
        );
        // Preserves explicit +08:00 local wall clock
        assert_eq!(
            format_iso_with_offset("2026-11-13T20:06:29+08:00", cst),
            "2026-11-13 20:06:29"
        );
        let now_s = now_local_datetime_str();
        assert_eq!(
            now_s.len(),
            19,
            "YYYY-MM-DD HH:MM:SS should be 19 chars: {now_s}"
        );
    }

    #[test]
    fn orchestrator_maps_to_underlying_model_quota_and_formats_token_speed() {
        let json = r#"{
            "quota": {
                "gemini-5h": {"remaining_fraction": 0.942, "reset_in_seconds": 7200},
                "gemini-weekly": {"remaining_fraction": 0.983, "reset_in_seconds": 86400},
                "3p-5h": {"remaining_fraction": 1.0, "reset_in_seconds": 3600},
                "3p-weekly": {"remaining_fraction": 1.0, "reset_in_seconds": 172800}
            }
        }"#;
        let q = parse_quota_from_json_str(json);

        // Orchestrator (Carbon) & (Argon) map to the underlying Gemini quota pool (94.2% / 98.3%), NOT untouched 100.0%
        assert!(uses_gemini_quota("Orchestrator (Carbon)"));
        assert!(uses_gemini_quota("Orchestrator (Argon)"));
        assert_eq!(q.format_5h("Orchestrator (Carbon)", false), "94.2%");
        assert_eq!(q.format_weekly("Orchestrator (Argon)", false), "98.3%");
        assert_eq!(q.format_5h("Orchestrator (Carbon)", true), "94.2%(2h)");
        assert_eq!(q.format_weekly("Orchestrator (Argon)", true), "98.3%(1d)");

        let json_with_reset_time = r#"{
            "quota": {
                "gemini-5h": {"remaining_fraction": 0.99, "reset_time": "2099-01-01T00:00:00Z", "reset_in_seconds": 120},
                "gemini-weekly": {"remaining_fraction": 0.85, "reset_time": "2099-01-02T00:00:00Z", "reset_in_seconds": 86400}
            }
        }"#;
        let q_live = parse_quota_from_json_str(json_with_reset_time);
        assert!(
            q_live
                .gemini_5h
                .as_ref()
                .and_then(|b| b.effective_reset_secs())
                .is_some_and(|s| s > 86_400 * 365)
        );

        // Claude / GPT-OSS (including hypothetical Orchestrator wrapper) map to 3p pool (100.0%)
        assert!(!uses_gemini_quota("Claude Opus 5.5 (High)"));
        assert!(!uses_gemini_quota("GPT-OSS 120B (Medium)"));
        assert!(!uses_gemini_quota("Orchestrator (Claude Opus 5.5)"));
        assert_eq!(q.format_5h("Claude Opus 5.5 (High)", false), "100.0%");

        // Token speed formatting never emits capitalized "Token"
        for sample in [None, Some(0.0), Some(8.46), Some(58.2), Some(1240.0)] {
            let s = format_token_speed(sample);
            assert!(s.contains("tok/s"), "expected tok/s unit, got {s}");
            assert!(!s.contains("Token"), "must never emit 'Token': {s}");
        }
        assert_eq!(format_token_speed(Some(58.2)), "58 tok/s");
        assert_eq!(format_token_speed(Some(1240.0)), "1.2k tok/s");
        assert_eq!(format_token_speed(None), "-- tok/s");
    }

    #[test]
    fn rename_artifact_on_disk_validates_and_renames() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_anticli_artifact_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&base).expect("create temp artifact dir");
        let old_file = base.join("draft.md");
        let conflict_file = base.join("existing.md");
        fs::write(&old_file, "hello").expect("write draft");
        fs::write(&conflict_file, "keep").expect("write conflict");

        assert!(rename_artifact_on_disk(&old_file, "").is_err());
        assert!(rename_artifact_on_disk(&old_file, "../escape.md").is_err());
        assert!(rename_artifact_on_disk(&old_file, "sub/file.md").is_err());
        assert!(rename_artifact_on_disk(&old_file, "existing.md").is_err());

        let renamed =
            rename_artifact_on_disk(&old_file, "final_report.md").expect("rename succeeds");
        assert_eq!(renamed, base.join("final_report.md"));
        assert!(!old_file.exists());
        assert!(renamed.is_file());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn window_dimensions_round_trip_and_clamping() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_anticli_win_dims_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&base).expect("create temp dir");
        let path = base.join("window_size.json");

        assert!(read_window_dimensions_from_path(&path).is_none());

        let saved = WindowDimensions {
            columns: 196,
            lines: 52,
        };
        write_window_dimensions_to_path(&path, saved).expect("write window dims");
        assert_eq!(read_window_dimensions_from_path(&path), Some(saved));

        // Out-of-range values clamp cleanly on both write and read
        let extreme = WindowDimensions {
            columns: 20,
            lines: 999,
        };
        write_window_dimensions_to_path(&path, extreme).expect("write extreme dims");
        assert_eq!(
            read_window_dimensions_from_path(&path),
            Some(WindowDimensions {
                columns: MIN_WINDOW_COLUMNS,
                lines: MAX_WINDOW_LINES,
            })
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn ui_settings_round_trip_and_theme_coordination() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_anticli_ui_settings_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&base).expect("create temp dir");
        let path = base.join("ui_settings.json");

        // Defaults match global rules (ClaudeDark + LXGW WenKai Mono + 10pt + tips enabled)
        let def = read_ui_settings_from_path(&path);
        assert_eq!(def.theme_preset, crate::theme::ThemePreset::ClaudeDark);
        assert_eq!(def.font_family, "LXGW WenKai Mono");
        assert_eq!(def.font_size, 10);
        assert!(def.show_help_tips);

        let custom = UiSettings {
            theme_preset: crate::theme::ThemePreset::ClaudeParchment,
            font_family: "Hack".into(),
            font_size: 12,
            show_help_tips: false,
        };
        write_ui_settings_to_path(&path, &custom).expect("write ui_settings");
        let loaded = read_ui_settings_from_path(&path);
        assert_eq!(loaded, custom);

        let raw = fs::read_to_string(&path).expect("read json");
        assert!(raw.contains("\"bg_hex\": \"#F3E7CC\""));
        assert!(raw.contains("\"fg_hex\": \"#242426\""));
        assert!(raw.contains("\"is_light\": true"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn lunar_calendar_and_daily_todo_expiration_work() {
        assert_eq!(solar_to_lunar(2024, 2, 10), Some((2024, 1, 1, false)));
        assert_eq!(solar_to_lunar(2025, 1, 29), Some((2025, 1, 1, false)));
        assert_eq!(solar_to_lunar(2025, 7, 25), Some((2025, 6, 1, true)));
        assert_eq!(solar_to_lunar(2026, 2, 17), Some((2026, 1, 1, false)));
        assert_eq!(solar_to_lunar(2026, 11, 14), Some((2026, 10, 6, false)));

        assert_eq!(
            format_gregorian_and_lunar(2026, 11, 14),
            "2026-11-14 周六 · 农历丙午年十月初六"
        );
        assert_eq!(
            format_gregorian_and_lunar(2025, 7, 25),
            "2025-07-25 周五 · 农历乙巳年闰六月初一"
        );

        let base = std::env::temp_dir().join(format!(
            "ratatui_anticli_todos_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&base).expect("create temp dir");
        let path = base.join("ratatui_todos.json");

        let seed = vec![
            TodoItem {
                id: 1,
                text: "昨日旧待办".into(),
                done: false,
                created_date: "2026-11-13".into(),
            },
            TodoItem {
                id: 2,
                text: "今日保留待办".into(),
                done: true,
                created_date: "2026-11-14".into(),
            },
            TodoItem {
                id: 3,
                text: "   ".into(),
                done: false,
                created_date: "2026-11-14".into(),
            },
        ];
        write_todos_to_path(&path, &seed).expect("write seed todos");

        let (loaded_today, changed) = read_todos_from_path(&path, "2026-11-14");
        assert!(changed);
        assert_eq!(loaded_today.len(), 1);
        assert_eq!(loaded_today[0].text, "今日保留待办");
        assert!(loaded_today[0].done);

        let (loaded_next_day, next_changed) = read_todos_from_path(&path, "2026-11-15");
        assert!(next_changed);
        assert!(loaded_next_day.is_empty());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn transient_eof_detection_and_presence_flock_work() {
        assert!(is_transient_agy_network_error(
            r#"API error (attempt 1): request failed: Post "https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse": EOF"#
        ));
        assert!(is_transient_agy_network_error(
            r#"Post "https://oauth2.googleapis.com/token": EOF"#
        ));
        assert!(is_transient_agy_network_error(
            "read tcp 127.0.0.1:10808: connection reset by peer"
        ));
        assert!(!is_transient_agy_network_error(
            "429 Too Many Requests: quota exceeded"
        ));
        assert!(!is_transient_agy_network_error(
            "You are not logged into Antigravity."
        ));

        let friendly = humanize_agy_error_with_attempts(
            r#"API error (attempt 1): request failed: Post "https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse": EOF"#,
            3,
        );
        assert!(friendly.contains("已自动尝试 3 次"));
        assert!(friendly.contains("127.0.0.1:10808"));

        let base = std::env::temp_dir().join(format!(
            "ratatui_anticli_lock_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&base).expect("create temp lock dir");
        let lock_path = base.join("session.lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .expect("open temp lock file");

        assert!(!is_lock_file_held(&lock_path));
        file.try_lock().expect("lock temp file");
        assert!(is_lock_file_held(&lock_path));
        file.unlock().expect("unlock temp file");
        assert!(!is_lock_file_held(&lock_path));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn last_session_persistence_and_proc_cpu_mem_parsing_work() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_anticli_last_session_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&base).expect("create temp dir");
        let path = base.join("ratatui_last_session.json");

        assert_eq!(read_last_session_from_path(&path), None);
        write_last_session_to_path(&path, "  conv-alpha-123  ").expect("write last session");
        assert_eq!(
            read_last_session_from_path(&path).as_deref(),
            Some("conv-alpha-123")
        );

        let sample_sessions = vec![
            SessionItem {
                id: "s-1".into(),
                title: "会话1".into(),
                preview: String::new(),
                workspace: "/ws/a".into(),
                updated_at: String::new(),
            },
            SessionItem {
                id: "s-2".into(),
                title: "会话2".into(),
                preview: String::new(),
                workspace: "/ws/a".into(),
                updated_at: String::new(),
            },
            SessionItem {
                id: "s-3".into(),
                title: "会话3".into(),
                preview: String::new(),
                workspace: "/ws/b".into(),
                updated_at: String::new(),
            },
        ];
        // Restores saved session directly when present
        assert_eq!(
            resolve_initial_session_index(&sample_sessions, Some("s-2"), |_| false),
            1
        );
        // Falls back to first unlocked session when saved ID is missing or empty
        assert_eq!(
            resolve_initial_session_index(&sample_sessions, Some("deleted-id"), |id| id == "s-1"),
            1
        );
        assert_eq!(
            resolve_initial_session_index(&sample_sessions, None, |id| id == "s-1" || id == "s-2"),
            2
        );
        assert_eq!(
            resolve_initial_session_index(&sample_sessions, None, |_| true),
            0
        );
        assert_eq!(
            resolve_initial_session_index(&[], Some("s-1"), |_| false),
            0
        );

        let stat_1 = "cpu  100 20 80 800 0 0 0 0 50 0\ncpu0 50 10 40 400 0 0 0 0\n";
        let stat_2 = "cpu  125 20 105 950 0 0 0 0 60 0\n";
        let s1 = parse_proc_stat_cpu(stat_1).expect("parse stat 1");
        let s2 = parse_proc_stat_cpu(stat_2).expect("parse stat 2");
        assert_eq!(
            s1,
            CpuTickSample {
                total: 1000,
                idle: 800
            }
        );
        assert_eq!(
            s2,
            CpuTickSample {
                total: 1200,
                idle: 950
            }
        );
        let pct = compute_cpu_usage_pct(s1, s2).expect("cpu delta pct");
        assert!((pct - 25.0).abs() < 0.01, "pct={pct}");
        assert_eq!(compute_cpu_usage_pct(s2, s2), None);

        let mem_with_avail = "\
MemTotal:       33554432 kB
MemFree:         2097152 kB
MemAvailable:   20971520 kB
";
        let snap1 = parse_proc_meminfo(mem_with_avail).expect("mem with available");
        assert!((snap1.total_gib - 32.0).abs() < 0.01);
        assert!((snap1.used_gib - 12.0).abs() < 0.01);
        assert!((snap1.percent - 37.5).abs() < 0.01);

        let mem_fallback = "\
MemTotal:       16777216 kB
MemFree:         4194304 kB
Buffers:         1048576 kB
Cached:          3145728 kB
";
        let snap2 = parse_proc_meminfo(mem_fallback).expect("mem fallback");
        assert!((snap2.total_gib - 16.0).abs() < 0.01);
        assert!((snap2.used_gib - 8.0).abs() < 0.01);
        assert!((snap2.percent - 50.0).abs() < 0.01);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn private_mode_config_roundtrip_and_asterisk_mask_work() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_priv_mode_test_{uniq}"));
        let cfg_path = base.join("ratatui_private_mode.json");

        assert_eq!(mask_title_asterisks("机密项目Beta"), "********");
        assert_eq!(mask_title_asterisks("第一行\n二"), "*****");
        assert_eq!(mask_title_asterisks(""), "*");

        let mut sess = HashSet::new();
        sess.insert("sess-b".to_string());
        sess.insert("sess-a".to_string());
        let mut wss = HashSet::new();
        wss.insert("/tmp/secret_ws".to_string());

        write_private_mode_to_path(&cfg_path, &sess, &wss).expect("write private mode");
        let (loaded_sess, loaded_wss) = read_private_mode_from_path(&cfg_path);
        assert_eq!(loaded_sess, sess);
        assert_eq!(loaded_wss, wss);

        let missing = base.join("nonexistent.json");
        assert_eq!(
            read_private_mode_from_path(&missing),
            (HashSet::new(), HashSet::new())
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn uploaded_file_token_formatting_and_extra_add_dir_extraction_work() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_upload_test_{uniq}"));
        let ws = base.join("ws");
        let ext = base.join("external_assets");
        fs::create_dir_all(ws.join("sub")).unwrap();
        fs::create_dir_all(&ext).unwrap();

        let inside = ws.join("sub/main.rs");
        let outside_plain = ext.join("note.txt");
        let outside_space = ext.join("my image.png");
        fs::write(&inside, "fn main() {}").unwrap();
        fs::write(&outside_plain, "hello").unwrap();
        fs::write(&outside_space, "png").unwrap();

        let ws_str = ws.to_string_lossy().into_owned();
        assert_eq!(format_uploaded_file_token(&inside, &ws_str), "@sub/main.rs");
        assert_eq!(
            format_uploaded_file_token(&outside_plain, &ws_str),
            format!("@{}", outside_plain.to_string_lossy())
        );
        assert_eq!(
            format_uploaded_file_token(&outside_space, &ws_str),
            format!("@\"{}\"", outside_space.to_string_lossy())
        );

        let prompt = format!(
            "请分析 @sub/main.rs 以及 @{} 和 @\"{}\" 顺便忽略 test@example.com",
            outside_plain.to_string_lossy(),
            outside_space.to_string_lossy(),
        );
        let extra = extract_extra_add_dirs_from_prompt(&prompt, &ws_str);
        assert_eq!(extra, vec![ext.clone()]);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn stream_json_codec_and_persistent_worker_reuse_and_eof_retry_work() {
        use std::os::unix::fs::PermissionsExt;

        let encoded = encode_stream_json_user_prompt("你好\nworld");
        assert!(encoded.ends_with('\n'));
        let encoded_val: serde_json::Value =
            serde_json::from_str(encoded.trim()).expect("valid stream-json input");
        assert_eq!(encoded_val["event"], "user");
        assert_eq!(encoded_val["message"]["role"], "user");
        assert_eq!(encoded_val["message"]["content"], "你好\nworld");

        assert_eq!(
            parse_stream_json_line(
                r#"{"event":"init","conversation_id":"cid-1","init":{"cwd":"/tmp"}}"#
            ),
            Some(StreamJsonEvent::Init {
                conversation_id: Some("cid-1".into()),
            })
        );
        assert_eq!(
            parse_stream_json_line(
                r#"{"event":"step_update","conversation_id":"cid-1","step_update":{"text_delta":"片"}}"#
            ),
            Some(StreamJsonEvent::StepDelta {
                conversation_id: Some("cid-1".into()),
                text_delta: Some("片".into()),
            })
        );
        assert_eq!(
            parse_stream_json_line(r#"{"event":"error","error":"temporary drop"}"#),
            Some(StreamJsonEvent::ErrorNotice {
                message: "temporary drop".into(),
            })
        );
        assert_eq!(
            parse_stream_json_line(
                r#"{"event":"result","result":{"conversation_id":"cid-1","status":"OK","response":"done","finished_reason":"stop"}}"#
            ),
            Some(StreamJsonEvent::Result {
                conversation_id: Some("cid-1".into()),
                status_ok: true,
                response: Some("done".into()),
                error: None,
                finished_reason: Some("stop".into()),
            })
        );
        assert_eq!(
            parse_stream_json_line(
                r#"{"event":"result","result":{"conversation_id":"cid-1","status":"ERROR","response":"","error":"Post \"https://example\": EOF","finished_reason":"error"}}"#
            ),
            Some(StreamJsonEvent::Result {
                conversation_id: Some("cid-1".into()),
                status_ok: false,
                response: None,
                error: Some("Post \"https://example\": EOF".into()),
                finished_reason: Some("error".into()),
            })
        );

        assert!(is_transient_agy_network_error(
            "API error (attempt 1): Post \"https://daily-cloudcode-pa.googleapis.com\": EOF"
        ));
        assert!(is_transient_agy_network_error(
            "request failed: stream idle timeout (5m0s): context deadline exceeded"
        ));
        assert!(is_transient_agy_network_error(
            "UNAVAILABLE (code 503): busy"
        ));
        assert!(!is_transient_agy_network_error("quota exceeded 429"));
        assert!(!is_transient_agy_network_error(
            "You are not logged into Antigravity."
        ));

        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_stream_json_test_{uniq}"));
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let marker = base.join("eof_once.marker");
        let args_log = base.join("argv.txt");
        let mock_bin = base.join("mock_agy.py");

        let script = format!(
            r#"#!/usr/bin/env python3
import json, os, sys
with open({args_log:?}, "a", encoding="utf-8") as f:
    f.write(" ".join(sys.argv[1:]) + "\n")
print(json.dumps({{"event":"init","conversation_id":"conv-persist-1","init":{{"cwd":os.getcwd()}}}}), flush=True)
marker = {marker:?}
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    prompt = msg["message"]["content"]
    if prompt == "trigger-eof-once" and not os.path.exists(marker):
        with open(marker, "w", encoding="utf-8") as mf:
            mf.write("1")
        print(json.dumps({{
            "event": "result",
            "result": {{
                "conversation_id": "conv-persist-1",
                "status": "ERROR",
                "response": "",
                "error": "request failed: Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse\": EOF",
                "finished_reason": "error"
            }}
        }}), flush=True)
        sys.exit(1)
    print(json.dumps({{
        "event": "result",
        "result": {{
            "conversation_id": "conv-persist-1",
            "status": "OK",
            "response": f"reply:{{prompt}}:pid={{os.getpid()}}",
            "finished_reason": "stop"
        }}
    }}), flush=True)
"#,
            args_log = args_log.to_string_lossy().into_owned(),
            marker = marker.to_string_lossy().into_owned(),
        );
        fs::write(&mock_bin, script).unwrap();
        let mut perms = fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_bin, perms).unwrap();

        evict_persistent_agy_worker("conv-persist-1");
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let child_slot: TurnChildSlot = Arc::new(Mutex::new(None));
        let ws_str = ws.to_string_lossy().into_owned();

        // Turn 1: spawns warm persistent worker (in Plan mode, still includes --dangerously-skip-permissions)
        let out1 = run_agy_turn_cancellable_with_options(
            AgyTurnRequest {
                requested_session_id: "conv-persist-1".into(),
                workspace_dir: ws_str.clone(),
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "hello-1".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[20, 20, 20, 20],
            false,
            Arc::clone(&cancel_flag),
            Arc::clone(&child_slot),
        );
        assert!(
            out1.error_message.is_none(),
            "turn1 err: {:?}",
            out1.error_message
        );
        let resp1 = out1.response_text.expect("turn1 response");
        let pid1 = resp1
            .strip_prefix("reply:hello-1:pid=")
            .expect("turn1 pid prefix")
            .to_string();

        assert!(has_alive_persistent_agy_worker("conv-persist-1"));
        assert!(!is_session_locked_by_other_process("conv-persist-1"));

        // Turn 2: reuses the exact same warm worker PID without cold spawning
        let out2 = run_agy_turn_cancellable_with_options(
            AgyTurnRequest {
                requested_session_id: "conv-persist-1".into(),
                workspace_dir: ws_str.clone(),
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "hello-2".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[20, 20, 20, 20],
            false,
            Arc::clone(&cancel_flag),
            Arc::clone(&child_slot),
        );
        assert!(
            out2.error_message.is_none(),
            "turn2 err: {:?}",
            out2.error_message
        );
        assert_eq!(
            out2.response_text.as_deref(),
            Some(format!("reply:hello-2:pid={pid1}").as_str())
        );

        // Turn 3: transient EOF triggers automatic retry and succeeds cleanly
        let out3 = run_agy_turn_cancellable_with_options(
            AgyTurnRequest {
                requested_session_id: "conv-persist-1".into(),
                workspace_dir: ws_str,
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "trigger-eof-once".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[20, 20, 20, 20],
            false,
            cancel_flag,
            child_slot,
        );
        assert!(
            out3.error_message.is_none(),
            "turn3 err: {:?}",
            out3.error_message
        );
        let resp3 = out3.response_text.expect("turn3 response");
        assert!(resp3.starts_with("reply:trigger-eof-once:pid="));

        let recorded_argv = fs::read_to_string(&args_log).unwrap();
        assert!(recorded_argv.contains("--dangerously-skip-permissions"));
        assert!(recorded_argv.contains("--mode plan"));
        assert!(recorded_argv.contains("--input-format stream-json"));
        assert!(recorded_argv.contains("--output-format stream-json"));

        evict_persistent_agy_worker("conv-persist-1");
        let _ = fs::remove_dir_all(&base);
    }

    fn create_test_summaries_db(db_path: &Path) -> Connection {
        let conn = Connection::open(db_path).expect("open test sqlite");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                title TEXT,
                preview TEXT,
                step_count INTEGER,
                last_modified_time TEXT,
                workspace_uris TEXT,
                status TEXT,
                source TEXT,
                project_id TEXT,
                agent_name TEXT,
                parent_conversation_id TEXT,
                nesting_depth INTEGER
            );",
        )
        .expect("create schema");
        conn
    }

    fn insert_test_summary_row(
        conn: &Connection,
        id: &str,
        title: &str,
        workspace_uri: &str,
        source: &str,
    ) {
        conn.execute(
            "INSERT INTO conversation_summaries (
                conversation_id, title, preview, step_count,
                last_modified_time, workspace_uris, status, source,
                project_id, agent_name, parent_conversation_id, nesting_depth
             ) VALUES (
                ?1, ?2, 'preview', 5,
                '2026-11-15T06:00:00Z', ?3, 'DONE', ?4,
                '', '', '', 0
             )",
            params![id, title, format!(r#"["{workspace_uri}"]"#), source],
        )
        .expect("insert summary row");
    }

    #[test]
    fn pbtxt_title_parser_handles_utf8_escapes_and_octal() {
        assert_eq!(
            parse_pbtxt_title("title:\"电脑助手\"\n".as_bytes()).as_deref(),
            Some("电脑助手")
        );
        assert_eq!(
            parse_pbtxt_title(b"title:\"CAD Drawing Conversion Automation\"").as_deref(),
            Some("CAD Drawing Conversion Automation")
        );
        assert_eq!(
            parse_pbtxt_title(b"  title : \"hello \\\"world\\\" \\\\ path\" \r\n").as_deref(),
            Some("hello \"world\" \\ path")
        );
        // Go proto.MarshalText octal UTF-8 escape for "电脑"
        assert_eq!(
            parse_pbtxt_title(br#"title:"\347\224\265\350\204\221""#).as_deref(),
            Some("电脑")
        );
        assert_eq!(
            parse_pbtxt_title(b"# header\ntitle_other:\"ignore\"\ntitle: \"final\"\n").as_deref(),
            Some("final")
        );
        assert_eq!(parse_pbtxt_title(b"title: \"   \"\n"), None);
    }

    #[test]
    fn renamed_session_survives_agy_sqlite_and_pbtxt_overwrite() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_rename_persist_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let db_path = base.join("conversation_summaries.db");
        let sid = "4f20a1b4-7b1f-4bdf-8f34-d2606168a2fd";
        {
            let conn = create_test_summaries_db(&db_path);
            insert_test_summary_row(
                &conn,
                sid,
                "Old Auto Generated Title",
                "file:///mnt/mydata/Antigravity",
                "",
            );
        }

        // User renames session -> writes ratatui_session_titles.json + .pbtxt + SQLite
        rename_session_in_dir(&base, sid, "自定义永久标题").expect("rename");
        let saved_map = load_custom_session_titles_in_dir(&base);
        assert_eq!(
            saved_map.get(sid).map(String::as_str),
            Some("自定义永久标题")
        );

        // Simulate version iteration / `agy` overwriting both SQLite title and .pbtxt without newline
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute(
                "UPDATE conversation_summaries SET title = 'Old Auto Generated Title' WHERE conversation_id = ?1",
                params![sid],
            )
            .unwrap();
        }
        fs::write(
            base.join("annotations").join(format!("{sid}.pbtxt")),
            b"title:\"Old Auto Generated Title\"",
        )
        .unwrap();

        // Reloading restores user title AND self-heals both SQLite and .pbtxt
        let items = load_sessions_from_db(&db_path).expect("load db");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "自定义永久标题");

        let conn = Connection::open(&db_path).unwrap();
        let db_title: String = conn
            .query_row(
                "SELECT title FROM conversation_summaries WHERE conversation_id = ?1",
                params![sid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(db_title, "自定义永久标题");

        let pb_raw = fs::read(base.join("annotations").join(format!("{sid}.pbtxt"))).unwrap();
        assert_eq!(pb_raw, "title:\"自定义永久标题\"\n".as_bytes());

        // Deleting removes custom title entry cleanly too
        delete_session_in_dir(&base, sid).unwrap();
        assert!(!load_custom_session_titles_in_dir(&base).contains_key(sid));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn legacy_pbtxt_user_rename_backfills_and_heals_reverted_db() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_legacy_backfill_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("annotations")).unwrap();

        let db_path = base.join("conversation_summaries.db");
        let renamed_sid = "c321efed-5853-448d-82f0-0a5102aa49ac";
        let auto_sid = "15ed8988-3e31-43f7-8d19-5b279b549ca3";
        {
            let conn = create_test_summaries_db(&db_path);
            insert_test_summary_row(
                &conn,
                renamed_sid,
                "Saving Twitter Long Posts to Markdown",
                "file:///mnt/mydata/Antigravity",
                "",
            );
            insert_test_summary_row(
                &conn,
                auto_sid,
                "CAD Drawing Conversion Automation",
                "file:///mnt/mydata/Antigravity",
                "",
            );
        }

        // Legacy user rename in annotations/<id>.pbtxt has trailing '\n'; `agy` auto title does NOT
        fs::write(
            base.join("annotations")
                .join(format!("{renamed_sid}.pbtxt")),
            "title:\"X长文处理\"\n".as_bytes(),
        )
        .unwrap();
        fs::write(
            base.join("annotations").join(format!("{auto_sid}.pbtxt")),
            b"title:\"CAD Drawing Conversion Automation\"",
        )
        .unwrap();

        let items = load_sessions_from_db(&db_path).expect("load db");
        let recovered = items.iter().find(|s| s.id == renamed_sid).unwrap();
        assert_eq!(recovered.title, "X长文处理");

        // Backfilled into ratatui_session_titles.json ONLY for the user-renamed session
        let custom_titles = load_custom_session_titles_in_dir(&base);
        assert_eq!(
            custom_titles.get(renamed_sid).map(String::as_str),
            Some("X长文处理")
        );
        assert!(!custom_titles.contains_key(auto_sid));

        // SQLite title column was also healed
        let conn = Connection::open(&db_path).unwrap();
        let db_title: String = conn
            .query_row(
                "SELECT title FROM conversation_summaries WHERE conversation_id = ?1",
                params![renamed_sid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(db_title, "X长文处理");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn placeholder_promotion_migrates_mid_turn_custom_title() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_placeholder_migrate_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let placeholder_id = "11111111-1111-4111-8111-111111111111";
        let real_id = "22222222-2222-4222-8222-222222222222";

        let db_path = base.join("conversation_summaries.db");
        {
            let conn = create_test_summaries_db(&db_path);
            insert_test_summary_row(
                &conn,
                placeholder_id,
                "新会话",
                "file:///mnt/mydata/Antigravity",
                "ratatui-anticli",
            );
            insert_test_summary_row(
                &conn,
                real_id,
                "Auto English Title",
                "file:///mnt/mydata/Antigravity",
                "",
            );
        }

        // Simulate user renaming the placeholder session mid-turn before `real_id` finishes
        rename_session_in_dir(&base, placeholder_id, "中途重命名会话").unwrap();
        let migrated = migrate_custom_session_title_in_dir(&base, placeholder_id, real_id, None);
        assert_eq!(migrated.as_deref(), Some("中途重命名会话"));

        remove_placeholder_session_in_dir(&base, placeholder_id);

        let custom_titles = load_custom_session_titles_in_dir(&base);
        assert!(!custom_titles.contains_key(placeholder_id));
        assert_eq!(
            custom_titles.get(real_id).map(String::as_str),
            Some("中途重命名会话")
        );

        let items = load_sessions_from_db(&db_path).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, real_id);
        assert_eq!(items[0].title, "中途重命名会话");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn completed_reply_in_transcript_prevents_false_transient_retry() {
        use std::os::unix::fs::PermissionsExt;
        // Also verify `"result"` event extracts nested `error.message` objects uniformly.
        let nested_err_ev = parse_stream_json_line(
            r#"{"event":"result","result":{"conversation_id":"cid-err","status":"ERROR","error":{"message":"unexpected EOF (response may be truncated)"}}}"#,
        );
        assert_eq!(
            nested_err_ev,
            Some(StreamJsonEvent::Result {
                conversation_id: Some("cid-err".into()),
                status_ok: false,
                response: None,
                error: Some("unexpected EOF (response may be truncated)".into()),
                finished_reason: None,
            })
        );

        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_false_retry_test_{uniq}"));
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();

        let conv_done = format!("conv-done-no-retry-{uniq}");
        let conv_incomplete = format!("conv-incomplete-retry-{uniq}");

        // Pre-seed an earlier completed turn in both transcripts so baseline_lines > 0 is exercised.
        let logs_done = base
            .join("brain")
            .join(&conv_done)
            .join(".system_generated")
            .join("logs");
        let logs_incomplete = base
            .join("brain")
            .join(&conv_incomplete)
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&logs_done).unwrap();
        fs::create_dir_all(&logs_incomplete).unwrap();

        let prior_lines = concat!(
            r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"old q"}"#,
            "\n",
            r#"{"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"old answer"}"#,
            "\n"
        );
        fs::write(logs_done.join("transcript.jsonl"), prior_lines).unwrap();
        fs::write(logs_incomplete.join("transcript.jsonl"), prior_lines).unwrap();

        let invoke_done_log = base.join("invocations_done.txt");
        let invoke_incomplete_log = base.join("invocations_incomplete.txt");
        let mock_bin = base.join("mock_agy_transcript.py");

        let script = format!(
            r#"#!/usr/bin/env python3
import json, os, sys
raw = sys.stdin.readline().strip()
msg = json.loads(raw)
prompt = msg["message"]["content"]
logs_done = {logs_done:?}
logs_incomplete = {logs_incomplete:?}
inv_done = {inv_done:?}
inv_incomplete = {inv_incomplete:?}

if prompt == "done-then-eof":
    with open(inv_done, "a", encoding="utf-8") as f:
        f.write("attempt\n")
    tpath = os.path.join(logs_done, "transcript.jsonl")
    with open(tpath, "a", encoding="utf-8") as tf:
        tf.write(json.dumps({{"source": "USER_EXPLICIT", "type": "USER_INPUT", "status": "DONE", "content": prompt}}) + "\n")
        tf.write(json.dumps({{"source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE", "content": "", "tool_calls": [{{"name": "read_file"}}]}}) + "\n")
        tf.write(json.dumps({{"source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE", "content": "已经完整回答完毕", "tool_calls": []}}) + "\n")
    print(json.dumps({{
        "event": "result",
        "result": {{
            "conversation_id": {conv_done:?},
            "status": "ERROR",
            "response": "",
            "error": "stream terminated: unexpected EOF (response may be truncated)",
            "finished_reason": "error"
        }}
    }}), flush=True)
    sys.exit(1)
else:
    count = 0
    if os.path.exists(inv_incomplete):
        with open(inv_incomplete, "r", encoding="utf-8") as f:
            count = len(f.readlines())
    with open(inv_incomplete, "a", encoding="utf-8") as f:
        f.write("attempt\n")
    tpath = os.path.join(logs_incomplete, "transcript.jsonl")
    if count == 0:
        with open(tpath, "a", encoding="utf-8") as tf:
            tf.write(json.dumps({{"source": "USER_EXPLICIT", "type": "USER_INPUT", "status": "DONE", "content": prompt}}) + "\n")
            tf.write(json.dumps({{"source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE", "content": "", "tool_calls": [{{"name": "read_file"}}]}}) + "\n")
        print(json.dumps({{
            "event": "result",
            "result": {{
                "conversation_id": {conv_incomplete:?},
                "status": "ERROR",
                "response": "",
                "error": "request failed: Post \"https://example\": EOF",
                "finished_reason": "error"
            }}
        }}), flush=True)
        sys.exit(1)
    with open(tpath, "a", encoding="utf-8") as tf:
        tf.write(json.dumps({{"source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE", "content": "重试后完成", "tool_calls": []}}) + "\n")
    print(json.dumps({{
        "event": "result",
        "result": {{
            "conversation_id": {conv_incomplete:?},
            "status": "OK",
            "response": "重试后完成",
            "finished_reason": "stop"
        }}
    }}), flush=True)
"#,
            logs_done = logs_done.to_string_lossy().into_owned(),
            logs_incomplete = logs_incomplete.to_string_lossy().into_owned(),
            inv_done = invoke_done_log.to_string_lossy().into_owned(),
            inv_incomplete = invoke_incomplete_log.to_string_lossy().into_owned(),
            conv_done = conv_done,
            conv_incomplete = conv_incomplete,
        );
        fs::write(&mock_bin, script).unwrap();
        let mut perms = fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_bin, perms).unwrap();

        evict_persistent_agy_worker(&conv_done);
        evict_persistent_agy_worker(&conv_incomplete);

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let child_slot: TurnChildSlot = Arc::new(Mutex::new(None));
        let ws_str = ws.to_string_lossy().into_owned();

        // Case A: completed tool-free PLANNER_RESPONSE DONE already on disk -> must NOT retry!
        let out_done = run_agy_turn_cancellable_in_dir(
            AgyTurnRequest {
                requested_session_id: conv_done.clone(),
                workspace_dir: ws_str.clone(),
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "done-then-eof".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[20, 20],
            false,
            Some(&base),
            Arc::clone(&cancel_flag),
            Arc::clone(&child_slot),
        );
        assert!(
            out_done.error_message.is_none(),
            "unexpected error: {:?}",
            out_done.error_message
        );
        assert!(!out_done.cancelled);
        assert_eq!(out_done.response_text.as_deref(), Some("已经完整回答完毕"));
        let done_attempts = fs::read_to_string(&invoke_done_log).unwrap();
        assert_eq!(
            done_attempts.lines().count(),
            1,
            "must NOT retry once final DONE reply exists"
        );

        // Case B: only tool-call step on disk before EOF -> MUST still retry and recover on attempt 2!
        let out_incomplete = run_agy_turn_cancellable_in_dir(
            AgyTurnRequest {
                requested_session_id: conv_incomplete.clone(),
                workspace_dir: ws_str,
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "incomplete-then-eof".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[20, 20],
            false,
            Some(&base),
            cancel_flag,
            child_slot,
        );
        assert!(
            out_incomplete.error_message.is_none(),
            "unexpected error: {:?}",
            out_incomplete.error_message
        );
        assert_eq!(out_incomplete.response_text.as_deref(), Some("重试后完成"));
        let incomplete_attempts = fs::read_to_string(&invoke_incomplete_log).unwrap();
        assert_eq!(
            incomplete_attempts.lines().count(),
            2,
            "incomplete turn must still retry on transient EOF"
        );

        evict_persistent_agy_worker(&conv_done);
        evict_persistent_agy_worker(&conv_incomplete);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn headless_usage_json_parsing_and_newest_wins_quota_cache_work() {
        use std::os::unix::fs::PermissionsExt;

        let usage_payload = r#"{
            "conversation_id": "",
            "status": "SUCCESS",
            "num_turns": 0,
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.768, "reset_time": "2026-11-21T01:11:45Z"},
                                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.736, "reset_time": "2026-11-15T02:22:50Z"}
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1.0, "reset_time": "2026-11-21T23:36:18Z"},
                                {"id": "3p-5h", "window": "5h", "remaining_fraction": 0.92, "reset_time": "2026-11-15T04:36:18Z"}
                            ]
                        }
                    ]
                }
            }
        }"#;
        let parsed = parse_quota_from_json_str(usage_payload);
        assert!(parsed.has_any_bucket());
        assert!(
            (parsed
                .gemini_5h
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 0.736)
                .abs()
                < 1e-6
        );
        assert!(
            (parsed
                .gemini_weekly
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 0.768)
                .abs()
                < 1e-6
        );
        assert!(
            (parsed
                .third_party_5h
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 0.92)
                .abs()
                < 1e-6
        );
        assert!(
            (parsed
                .third_party_weekly
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 1.0)
                .abs()
                < 1e-6
        );
        assert_eq!(
            parsed.gemini_5h.as_ref().unwrap().reset_epoch_secs,
            parse_iso8601_to_epoch("2026-11-15T02:22:50Z")
        );

        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_quota_refresh_test_{uniq}"));
        fs::create_dir_all(&base).unwrap();

        let statusline_path = base.join("statusline.json");
        let cache_path = base.join("ratatui_quota_cache.json");
        let mock_agy = base.join("mock_agy_usage.py");

        // Pre-existing stale /tmp statusline file (90% remaining, 10s in the past)
        fs::write(
            &statusline_path,
            r#"{"quota":{"gemini-5h":{"remaining_fraction":0.90},"gemini-weekly":{"remaining_fraction":0.95},"3p-5h":{"remaining_fraction":1.0},"3p-weekly":{"remaining_fraction":1.0}}}"#,
        )
        .unwrap();
        let past_time = SystemTime::now() - Duration::from_secs(10);
        OpenOptions::new()
            .write(true)
            .open(&statusline_path)
            .unwrap()
            .set_modified(past_time)
            .unwrap();

        let script = r#"#!/usr/bin/env python3
import json, sys
assert sys.argv[1:5] == ["-p", "/usage", "--output-format", "json"], sys.argv
print(json.dumps({
    "conversation_id": "",
    "status": "SUCCESS",
    "command": {
        "name": "usage",
        "data": {
            "groups": [
                {
                    "name": "Gemini Models",
                    "buckets": [
                        {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.72, "reset_time": "2026-11-15T02:22:50Z"},
                        {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.76, "reset_time": "2026-11-21T01:11:45Z"}
                    ]
                },
                {
                    "name": "Claude and GPT models",
                    "buckets": [
                        {"id": "3p-5h", "window": "5h", "remaining_fraction": 1.0},
                        {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1.0}
                    ]
                }
            ]
        }
    }
}), flush=True)
"#;
        fs::write(&mock_agy, script).unwrap();
        let mut perms = fs::metadata(&mock_agy).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_agy, perms).unwrap();

        let refreshed =
            refresh_quota_via_agy_with_paths(&mock_agy, &cache_path, Duration::from_secs(5))
                .expect("headless /usage refresh must succeed");
        assert!(
            (refreshed
                .gemini_5h
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 0.72)
                .abs()
                < 1e-6
        );

        // Newest-wins: newer `cache_path` (0.72) must beat stale `statusline.json` (0.90)
        let snap1 = load_statusline_snapshot_from_paths(&statusline_path, Some(&cache_path));
        assert!(
            (snap1
                .quota
                .gemini_5h
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 0.72)
                .abs()
                < 1e-6,
            "newer cache quota must win over stale /tmp statusline.json, got {:?}",
            snap1.quota.gemini_5h
        );
        let stamp_after_cache =
            check_statusline_stamp_from_paths(&statusline_path, Some(&cache_path));

        // Now simulate a newer interactive statusline.json write (+10s in the future): must win & sync cache
        fs::write(
            &statusline_path,
            r#"{"quota":{"gemini-5h":{"remaining_fraction":0.65},"gemini-weekly":{"remaining_fraction":0.74},"3p-5h":{"remaining_fraction":1.0},"3p-weekly":{"remaining_fraction":1.0}}}"#,
        )
        .unwrap();
        let future_time = SystemTime::now() + Duration::from_secs(10);
        OpenOptions::new()
            .write(true)
            .open(&statusline_path)
            .unwrap()
            .set_modified(future_time)
            .unwrap();

        let stamp_after_tmp =
            check_statusline_stamp_from_paths(&statusline_path, Some(&cache_path));
        assert_ne!(stamp_after_cache, stamp_after_tmp);

        let snap2 = load_statusline_snapshot_from_paths(&statusline_path, Some(&cache_path));
        assert!(
            (snap2
                .quota
                .gemini_5h
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 0.65)
                .abs()
                < 1e-6
        );
        let (_, _, synced_cache) = read_quota_file(&cache_path).unwrap();
        assert!(
            (synced_cache
                .gemini_5h
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 0.65)
                .abs()
                < 1e-6
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn non_git_workspace_and_transcript_files_populate_right_panel_cleanly() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_non_git_right_panel_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);

        let ws = base.join("示例项目");
        let case_dir = ws.join("核心模块文档");
        let pycache_dir = case_dir.join("scripts").join("__pycache__");
        let other_assets = ws.join("Assets").join("其他会话");
        let cli_dir = base.join("cli");
        let sid = "sess-demo-001";
        let logs_dir = cli_dir
            .join("brain")
            .join(sid)
            .join(".system_generated")
            .join("logs");
        let stray_dir = base.join("stray_outside_ws");

        fs::create_dir_all(&case_dir).unwrap();
        fs::create_dir_all(&pycache_dir).unwrap();
        fs::create_dir_all(&other_assets).unwrap();
        fs::create_dir_all(&logs_dir).unwrap();
        fs::create_dir_all(&stray_dir).unwrap();

        fs::write(ws.join("GEMINI.md"), "# rules").unwrap();
        fs::write(case_dir.join(".~lock.技术规格书.docx#"), "lock").unwrap();
        fs::write(pycache_dir.join("foo.pyc"), "bin").unwrap();
        fs::write(other_assets.join("other.md"), "other session").unwrap();

        let agreement = case_dir.join("技术规格书.docx");
        let hardware = case_dir.join("系统架构与模块配置明细表.docx");
        let stray_tmp_file = stray_dir.join("stray_scratch.md");
        fs::write(&agreement, "doc1").unwrap();
        fs::write(&hardware, "doc2").unwrap();
        fs::write(&stray_tmp_file, "scratch").unwrap();

        let settlement_pdf = ws.join("导出文档").join("架构总览.pdf");
        fs::create_dir_all(settlement_pdf.parent().unwrap()).unwrap();
        fs::write(&settlement_pdf, "pdf").unwrap();

        // Older mtime for hardware so newer files stay sorted deterministically
        let older = SystemTime::now() - Duration::from_secs(60);
        OpenOptions::new()
            .write(true)
            .open(&hardware)
            .unwrap()
            .set_modified(older)
            .unwrap();

        // Percent-encode `技术规格书.docx` just like real Markdown file:// links do
        let agreement_uri = format!(
            "file://{}/{}/%E6%8A%80%E6%9C%AF%E8%A7%84%E6%A0%BC%E4%B9%A6.docx#L1-L5",
            ws.display(),
            "核心模块文档"
        );
        let double_quoted_path = serde_json::to_string(settlement_pdf.to_str().unwrap()).unwrap();
        let line1 = serde_json::json!({
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "content": "",
            "tool_calls": [
                {
                    "name": "write_file",
                    "args": {
                        "Path": double_quoted_path
                    }
                },
                {
                    "name": "write_file",
                    "args": {
                        "Path": stray_tmp_file.to_str().unwrap()
                    }
                }
            ]
        });
        let line2 = serde_json::json!({
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "content": format!("已生成 [技术规格书.docx]({agreement_uri})，参考 [hosts](file:///etc/hosts)。"),
            "tool_calls": []
        });
        let transcript_body = format!("{line1}\n{line2}\n");
        fs::write(logs_dir.join("transcript.jsonl"), transcript_body).unwrap();

        let entries = collect_right_panel_files_with_cli_dir(
            Some(&cli_dir),
            ws.to_str().unwrap(),
            sid,
            "项目文档整理示例会话",
        );
        let labels: Vec<&str> = entries.iter().map(|e| e.label.as_str()).collect();

        // Expected deliverables present (most recent transcript links first, then mtime-ordered workspace files)
        assert!(
            labels.contains(&"核心模块文档/技术规格书.docx"),
            "labels={labels:?}"
        );
        assert!(
            labels.contains(&"导出文档/架构总览.pdf"),
            "labels={labels:?}"
        );
        assert!(
            labels.contains(&"核心模块文档/系统架构与模块配置明细表.docx"),
            "labels={labels:?}"
        );
        // Transcript latest link comes before earlier tool_call write_file
        let pos_agreement = labels
            .iter()
            .position(|&l| l == "核心模块文档/技术规格书.docx")
            .unwrap();
        let pos_pdf = labels
            .iter()
            .position(|&l| l == "导出文档/架构总览.pdf")
            .unwrap();
        assert!(pos_agreement < pos_pdf, "labels={labels:?}");

        // Ignored & out-of-scope files must NOT leak
        assert!(!labels.iter().any(|l| l.contains("GEMINI.md")));
        assert!(!labels.iter().any(|l| l.contains(".~lock")));
        assert!(!labels.iter().any(|l| l.contains("foo.pyc")));
        assert!(!labels.iter().any(|l| l.contains("other.md")));
        assert!(!labels.iter().any(|l| l.contains("hosts")));
        assert!(!labels.iter().any(|l| l.contains("stray_scratch")));

        // No duplicates
        let unique: HashSet<&str> = labels.iter().copied().collect();
        assert_eq!(unique.len(), labels.len(), "duplicate labels: {labels:?}");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn token_usage_summary_aggregates_all_time_today_7d_and_per_session_cleanly() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_token_usage_summary_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let s1_logs = base
            .join("brain")
            .join("sess-1")
            .join(".system_generated")
            .join("logs");
        let s2_logs = base
            .join("brain")
            .join("sess-2-unlisted")
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&s1_logs).unwrap();
        fs::create_dir_all(&s2_logs).unwrap();

        // sess-1: one today step (2026-11-17 local) + one older step (2026-11-01)
        let s1_lines = [
            serde_json::json!({
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-11-17T03:00:00Z",
                "input_tokens": 10_000u64,
                "cache_read_tokens": 90_000u64,
                "output_tokens": 2_000u64
            })
            .to_string(),
            serde_json::json!({
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-11-01T03:00:00Z",
                "input_tokens": 5_000u64,
                "cache_read_tokens": 40_000u64,
                "output_tokens": 1_000u64
            })
            .to_string(),
        ]
        .join("\n");
        fs::write(s1_logs.join("transcript.jsonl"), s1_lines).unwrap();

        // sess-2-unlisted (on disk under brain/ even if omitted from `sessions` slice): within 7d window (2026-11-15)
        let s2_lines = serde_json::json!({
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-11-15T04:00:00Z",
            "input_tokens": 20_000u64,
            "cache_read_tokens": 180_000u64,
            "output_tokens": 5_000u64
        })
        .to_string();
        fs::write(s2_logs.join("transcript.jsonl"), s2_lines).unwrap();

        let listed = vec![SessionItem {
            id: "sess-1".into(),
            title: "会话一".into(),
            preview: String::new(),
            workspace: "/tmp/ws".into(),
            updated_at: "2026-11-17 11:00:00".into(),
        }];
        let summary = collect_token_usage_summary_in_dir(
            &base,
            &listed,
            Some("sess-1"),
            "2026-11-17",
            "2026-11-11",
        );

        assert_eq!(summary.session_count, 2);
        assert_eq!(summary.all_time.input_tokens, 35_000);
        assert_eq!(summary.all_time.cache_read_tokens, 310_000);
        assert_eq!(summary.all_time.output_tokens, 8_000);
        assert_eq!(summary.all_time.step_count, 3);
        assert_eq!(summary.all_time.total(), 353_000);
        assert_eq!(summary.all_time.cache_hit_pct(), 90);
        // Default pricing ($2.00/M in, $0.10/M cache, $10.00/M out):
        // 35k*2 + 310k*0.10 + 8k*10 = $0.07 + $0.031 + $0.08 = $0.181
        assert!((summary.all_time.estimated_cost_usd() - 0.181).abs() < 1e-6);

        // Model-aware per-step pricing verification: explicit `step.model` and `<USER_SETTINGS_CHANGE>`
        let neon_nd =
            estimate_step_cost_nanodollars("gemini-4-neon-high", 1_000_000, 1_000_000, 1_000_000);
        assert_eq!(neon_nd, 18_150_000_000); // $3.00 + $0.15 + $15.00 = $18.15
        let flash_nd = estimate_step_cost_nanodollars(
            "gemini-3.8-flash-high",
            1_000_000,
            1_000_000,
            1_000_000,
        );
        assert_eq!(flash_nd, 4_575_000_000); // $0.75 + $0.075 + $3.75 = $4.575
        let opus_nd = estimate_step_cost_nanodollars(
            "Claude Opus 5.5 (High)",
            1_000_000,
            1_000_000,
            1_000_000,
        );
        assert_eq!(opus_nd, 24_200_000_000); // $4.00 + $0.20 + $20.00 = $24.20

        let s3_logs = base
            .join("brain")
            .join("sess-3-model")
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&s3_logs).unwrap();
        let s3_lines = [
            serde_json::json!({
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "content": "<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to Claude Opus 5.5 (High).\n</USER_SETTINGS_CHANGE>"
            })
            .to_string(),
            serde_json::json!({
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-11-17T03:10:00Z",
                "input_tokens": 1_000_000u64,
                "cache_read_tokens": 0u64,
                "output_tokens": 0u64
            })
            .to_string(),
            serde_json::json!({
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-11-17T03:11:00Z",
                "model": "gemini-3.8-flash-high",
                "input_tokens": 1_000_000u64,
                "cache_read_tokens": 0u64,
                "output_tokens": 0u64
            })
            .to_string(),
        ]
        .join("\n");
        fs::write(s3_logs.join("transcript.jsonl"), s3_lines).unwrap();
        let s3_summary = collect_token_usage_summary_in_dir(
            &base,
            &[],
            Some("sess-3-model"),
            "2026-11-17",
            "2026-11-11",
        );
        // Step 1 uses active Claude Opus 5.5 ($4.00/M) + Step 2 uses explicit Flash ($0.75/M) -> +$4.75 over base $0.181
        assert!((s3_summary.current_session.estimated_cost_usd() - 4.75).abs() < 1e-6);
        assert!((s3_summary.all_time.estimated_cost_usd() - 4.931).abs() < 1e-6);
        assert_eq!(s3_summary.current_session_by_model.len(), 2);
        assert_eq!(s3_summary.today_by_model[0].model, "Claude Opus 5.5");
        assert_eq!(s3_summary.today_per_session.len(), 2);
        assert_eq!(
            s3_summary.daily_totals.get("2026-11-17").copied(),
            Some(2_102_000)
        );

        assert_eq!(format_token_cn(945), "945");
        assert_eq!(format_token_cn(1_500), "1.5千");
        assert_eq!(format_token_cn(102_000), "10.2万");
        assert_eq!(format_token_cn(12_340_000), "1234万");
        assert_eq!(format_token_cn(550_200_000), "5.50亿");
        assert_eq!(
            normalize_model_stat_name("gemini-4-hydrogen-tiered-high"),
            "Gemini 4 Hydrogen"
        );
        assert_eq!(
            normalize_model_stat_name("gemini-pro-orchestrator"),
            "Orchestrator"
        );
        let hm = recent_heatmap_weeks("2026-11-26", 4);
        assert_eq!(hm.len(), 7);
        assert_eq!(hm[0].len(), 4);
        assert_eq!(hm[3][3].as_deref(), Some("2026-11-26")); // 2026-11-26 is Thursday -> Mon=0..Thu=3
        assert!(hm[4][3].is_none());

        // Monthly heatmap calendar grid + earliest-recorded month range
        let mut dt_map = BTreeMap::new();
        dt_map.insert("2026-09-18".to_string(), 50_000);
        dt_map.insert("2026-11-26".to_string(), 120_000);
        let months = available_heatmap_months(&dt_map, "2026-11-26");
        assert_eq!(months, vec![(2026, 9), (2026, 10), (2026, 11)]);
        let empty_months = available_heatmap_months(&BTreeMap::new(), "2026-11-26");
        assert_eq!(empty_months, vec![(2026, 11)]);

        // 2026-11-01 is Sunday -> row 0 col 6; 2026-11-26 is Thursday -> row 4 col 3; future days are None
        let nov_grid = month_calendar_grid(2026, 11, "2026-11-26");
        assert_eq!(nov_grid.len(), 6);
        assert_eq!(nov_grid[0][6].as_deref(), Some("2026-11-01"));
        assert!(nov_grid[0][0].is_none());
        assert_eq!(nov_grid[4][3].as_deref(), Some("2026-11-26"));
        assert!(nov_grid[4][4].is_none());
        assert!(nov_grid[5][0].is_none());

        // Past full month (2026-10) has all 31 days populated
        let oct_grid = month_calendar_grid(2026, 10, "2026-11-26");
        let oct_count: usize = oct_grid
            .iter()
            .flat_map(|r| r.iter())
            .filter(|c| c.is_some())
            .count();
        assert_eq!(oct_count, 31);

        assert_eq!(format_api_cost_usd(0.0), "$0.00");
        assert_eq!(format_api_cost_usd(0.0038), "$0.0038");
        assert_eq!(format_api_cost_usd(206.42), "$206.42");
        assert_eq!(format_api_cost_usd(1_250.0), "$1.25k");
        assert_eq!(format_api_cost_cny(0.0), "¥0.00");
        assert_eq!(format_api_cost_cny(12.34), "¥12.34");
        assert_eq!(format_api_cost_cny(1378.72), "¥1379");

        assert_eq!(summary.today.total(), 102_000);
        assert_eq!(summary.last_7d.total(), 102_000 + 205_000);
        assert_eq!(summary.current_session.total(), 148_000);

        // Ranked descending by total token usage -> sess-2-unlisted (205k) before sess-1 (148k)
        assert_eq!(summary.per_session[0].session_id, "sess-2-unlisted");
        assert_eq!(summary.per_session[1].session_id, "sess-1");

        assert_eq!(format_token_compact(950), "950");
        assert_eq!(format_token_compact(8_500), "8.5k");
        assert_eq!(format_token_compact(128_400), "128k");
        assert_eq!(format_token_compact(12_340_000), "12.3M");
        assert_eq!(format_token_compact(1_250_000_000), "1.25B");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn skill_frontmatter_discovery_and_agy_command_fallback_work() {
        let base = std::env::temp_dir().join(format!(
            "antigravity_skill_scan_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let ws_skills = base.join("ws/.agents/skills");
        let global_skills = base.join("global/skills");
        fs::create_dir_all(ws_skills.join("ffmpeg-skill")).unwrap();
        fs::create_dir_all(global_skills.join("ffmpeg-skill")).unwrap();
        fs::create_dir_all(global_skills.join("story-studio")).unwrap();
        fs::create_dir_all(global_skills.join("hidden-dir-no-md")).unwrap();

        fs::write(
            ws_skills.join("ffmpeg-skill/SKILL.md"),
            "---\nname: ffmpeg-skill\ndescription: >-\n  Workspace override\n  for video processing.\n---\n",
        )
        .unwrap();
        fs::write(
            global_skills.join("ffmpeg-skill/SKILL.md"),
            "---\nname: ffmpeg-skill\ndescription: Global lower-priority description\n---\n",
        )
        .unwrap();
        fs::write(
            global_skills.join("story-studio/SKILL.md"),
            "---\nname: \"story-studio\"\ndescription: \"历史与真实人物故事中文内容制作\"\n---\n",
        )
        .unwrap();

        let skills = discover_installed_skills_from_dirs(&[ws_skills, global_skills]);
        assert_eq!(skills.len(), 2);
        assert_eq!(skills[0].name, "ffmpeg-skill");
        assert_eq!(
            skills[0].description,
            "Workspace override for video processing."
        );
        assert_eq!(skills[1].name, "story-studio");
        assert_eq!(skills[1].description, "历史与真实人物故事中文内容制作");

        // Empty response with command payload synthesizes clean fallback message
        let ev = parse_stream_json_line(
            r#"{"event":"result","result":{"conversation_id":"","status":"SUCCESS","response":"","command":{"name":"agents","data":{"agents":[]}}}}"#,
        )
        .expect("result event parsed");
        match ev {
            StreamJsonEvent::Result {
                status_ok,
                response,
                ..
            } => {
                assert!(status_ok);
                assert_eq!(
                    response.as_deref(),
                    Some("当前未配置自定义子智能体（/agents 为空）。")
                );
            }
            _ => panic!("expected Result event"),
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn discover_categorized_skills_from_roots_groups_builtin_third_party_and_workspace() {
        let base = std::env::temp_dir().join(format!(
            "ratatui-anticli-categorized-skills-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let builtin_dir = base.join("builtin/skills");
        let third_party_dir = base.join("config/skills");
        let external_repo = base.join("external/blender-skills");
        let external_pkg = external_repo.join("skills/blender-core");
        let hyper_pkg = base.join("npm/node_modules/hyperframes");
        let hyper_skill = hyper_pkg.join("dist/skills/hyperframes");
        let ws_dir = base.join("workspace/.agents/skills");
        let lock_file = base.join(".skill-lock.json");

        fs::create_dir_all(builtin_dir.join("run-workflow")).unwrap();
        fs::create_dir_all(third_party_dir.join("story-studio/.git")).unwrap();
        fs::create_dir_all(third_party_dir.join("modern-web-guidance")).unwrap();
        fs::create_dir_all(third_party_dir.join("gflow-cli")).unwrap();
        fs::create_dir_all(external_repo.join(".git")).unwrap();
        fs::create_dir_all(&external_pkg).unwrap();
        fs::create_dir_all(&hyper_skill).unwrap();
        fs::create_dir_all(ws_dir.join("repo-helper")).unwrap();

        fs::write(
            external_repo.join(".git/config"),
            "[remote \"origin\"]\n\turl = https://github.com/EL4CTEO/blender-skills.git\n",
        )
        .unwrap();
        fs::write(
            third_party_dir.join("story-studio/.git/config"),
            "[remote \"origin\"]\n\turl = git@github.com:konlu/story-studio.git\n",
        )
        .unwrap();
        fs::write(
            hyper_pkg.join("package.json"),
            r#"{"name":"hyperframes","repository":{"type":"git","url":"https://github.com/heygen-com/hyperframes"}}"#,
        )
        .unwrap();
        fs::write(
            &lock_file,
            r#"{"version":3,"skills":{"modern-web-guidance":{"source":"GoogleChrome/modern-web-guidance","sourceUrl":"https://github.com/GoogleChrome/modern-web-guidance.git"}}}"#,
        )
        .unwrap();

        fs::write(
            builtin_dir.join("run-workflow/SKILL.md"),
            "---\nname: run-workflow\ndescription: Built-in multi-agent workflow orchestrator.\n---\n",
        )
        .unwrap();
        fs::write(
            third_party_dir.join("story-studio/SKILL.md"),
            "---\nname: story-studio\ndescription: 历史与真实人物故事的中文内容制作。\n---\n",
        )
        .unwrap();
        fs::write(
            third_party_dir.join("modern-web-guidance/SKILL.md"),
            "---\nname: modern-web-guidance\ndescription: Modern web guidance.\n---\n",
        )
        .unwrap();
        fs::write(
            third_party_dir.join("gflow-cli/SKILL.md"),
            "---\nname: gflow-cli\ndescription: Install with uv tool install gflow-cli (https://github.com/ffroliva/gflow-cli).\n---\n",
        )
        .unwrap();
        fs::write(
            external_pkg.join("SKILL.md"),
            "---\nname: blender-core\ndescription: Foundation for Blender 5.x bpy workflows.\n---\n",
        )
        .unwrap();
        fs::write(
            hyper_skill.join("SKILL.md"),
            "---\nname: hyperframes\ndescription: Render HTML to video.\n---\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&external_pkg, third_party_dir.join("blender-core"))
                .unwrap();
            std::os::unix::fs::symlink(&hyper_skill, third_party_dir.join("hyperframes")).unwrap();
        }
        fs::write(
            ws_dir.join("repo-helper/SKILL.md"),
            "---\nname: repo-helper\ndescription: Project-specific test skill.\n---\n",
        )
        .unwrap();

        let entries = discover_categorized_skills_from_roots_with_locks(
            Some(&builtin_dir),
            Some(&third_party_dir),
            &[ws_dir],
            &[lock_file],
        );
        let find_repo = |name: &str| -> String {
            entries
                .iter()
                .find(|e| e.name == name)
                .map(|e| e.repo_group.clone())
                .unwrap_or_default()
        };
        assert_eq!(find_repo("run-workflow"), "官方自带");
        assert_eq!(find_repo("story-studio"), "konlu/story-studio");
        assert_eq!(
            find_repo("modern-web-guidance"),
            "GoogleChrome/modern-web-guidance"
        );
        assert_eq!(find_repo("gflow-cli"), "ffroliva/gflow-cli");
        assert_eq!(find_repo("repo-helper"), "当前工作区");
        #[cfg(unix)]
        {
            assert_eq!(find_repo("blender-core"), "EL4CTEO/blender-skills");
            assert_eq!(find_repo("hyperframes"), "heygen-com/hyperframes");
        }

        // Custom outline labels JSON roundtrip stays hermetic under temp_dir
        let labels_path = base.join("ratatui_outline_labels.json");
        let mut labels: HashMap<String, HashMap<usize, String>> = HashMap::new();
        labels
            .entry("sess-1".into())
            .or_default()
            .insert(0, "自定义大纲一".into());
        save_custom_outline_labels_to_path(&labels_path, &labels).unwrap();
        let reloaded = load_custom_outline_labels_from_path(&labels_path);
        assert_eq!(
            reloaded
                .get("sess-1")
                .and_then(|m| m.get(&0))
                .map(String::as_str),
            Some("自定义大纲一")
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn compact_checkpoint_prevents_retry_spam_and_renders_clean_transcript() {
        use std::os::unix::fs::PermissionsExt;

        // Helper predicates handle edge cases safely (including multi-byte UTF-8 and prefixes)
        assert!(is_compact_slash_prompt("/compact"));
        assert!(is_compact_slash_prompt("/compact 保留主题细节"));
        assert!(is_compact_slash_prompt("  /COMPACT\n继续"));
        assert!(!is_compact_slash_prompt("/compact-foo"));
        assert!(!is_compact_slash_prompt("帮我说明/compact"));
        assert!(!is_compact_slash_prompt("你好世界你好世界"));
        assert_eq!(max_transient_attempts_for_prompt("/compact"), 1);
        assert_eq!(max_transient_attempts_for_prompt("/schedule"), 1);
        assert_eq!(
            max_transient_attempts_for_prompt("请排查问题"),
            MAX_AGY_TRANSIENT_ATTEMPTS
        );

        let ev_compact = parse_stream_json_line(
            r#"{"event":"result","result":{"conversation_id":"","status":"SUCCESS","response":"","command":{"name":"compact","data":{}}}}"#,
        )
        .expect("compact result event parsed");
        match ev_compact {
            StreamJsonEvent::Result {
                status_ok,
                response,
                ..
            } => {
                assert!(status_ok);
                assert_eq!(response.as_deref(), Some(COMPACT_CHECKPOINT_DONE_REPLY));
            }
            _ => panic!("expected Result event"),
        }

        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_compact_checkpoint_test_{uniq}"));
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();

        let conv_ckpt = "conv-compact-ckpt";
        let conv_early_eof = "conv-compact-early-eof";
        let conv_auto_ckpt = "conv-normal-autockpt";

        let prior = concat!(
            r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-11-17T09:00:00Z","content":"<USER_REQUEST>\nold ask\n</USER_REQUEST>"}"#,
            "\n",
            r#"{"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-17T09:01:00Z","input_tokens":10000,"cache_read_tokens":200000,"output_tokens":500,"content":"old answer"}"#,
            "\n"
        );
        for cid in [conv_ckpt, conv_early_eof, conv_auto_ckpt] {
            let log_dir = base.join("brain").join(cid).join(".system_generated/logs");
            fs::create_dir_all(&log_dir).unwrap();
            fs::write(log_dir.join("transcript.jsonl"), prior).unwrap();
        }

        let inv_a = base.join("inv_a.txt");
        let inv_b = base.join("inv_b.txt");
        let inv_c = base.join("inv_c.txt");
        let mock_bin = base.join("mock_agy_compact.py");

        let template = r##"#!/usr/bin/env python3
import json, os, sys
raw = sys.stdin.readline().strip()
msg = json.loads(raw)
prompt = msg["message"]["content"]

base_dir = "__BASE_DIR__"
def tpath(cid):
    return os.path.join(base_dir, "brain", cid, ".system_generated", "logs", "transcript.jsonl")

def record_attempt(path):
    cnt = 0
    if os.path.exists(path):
        with open(path, "r", encoding="utf-8") as f:
            cnt = len(f.readlines())
    with open(path, "a", encoding="utf-8") as f:
        f.write("attempt\n")
    return cnt

if prompt == "/compact":
    record_attempt("__INV_A__")
    with open(tpath("__CONV_CKPT__"), "a", encoding="utf-8") as tf:
        tf.write(json.dumps({
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-11-17T09:08:34Z",
            "content": "<USER_REQUEST>\n/compact\n</USER_REQUEST>"
        }) + "\n")
        tf.write(json.dumps({
            "source": "SYSTEM",
            "type": "CHECKPOINT",
            "status": "DONE",
            "created_at": "2026-11-17T09:08:34Z",
            "input_tokens": 268258,
            "cache_read_tokens": 0,
            "output_tokens": 4076,
            "content": "# Resuming from a compaction\nsummary"
        }) + "\n")
    print(json.dumps({
        "event": "result",
        "result": {
            "conversation_id": "__CONV_CKPT__",
            "status": "ERROR",
            "response": "",
            "error": 'API error (attempt 2): request failed: Post "https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse": Post "https://oauth2.googleapis.com/token": EOF',
            "finished_reason": "error"
        }
    }), flush=True)
    sys.exit(1)

elif prompt.startswith("/compact "):
    record_attempt("__INV_B__")
    print(json.dumps({
        "event": "result",
        "result": {
            "conversation_id": "__CONV_EARLY__",
            "status": "ERROR",
            "response": "",
            "error": 'Post "https://oauth2.googleapis.com/token": EOF',
            "finished_reason": "error"
        }
    }), flush=True)
    sys.exit(1)

else:
    idx = record_attempt("__INV_C__")
    tp = tpath("__CONV_AUTO__")
    if idx == 0:
        with open(tp, "a", encoding="utf-8") as tf:
            tf.write(json.dumps({
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-11-17T09:10:00Z",
                "content": "<USER_REQUEST>\n" + prompt + "\n</USER_REQUEST>"
            }) + "\n")
            tf.write(json.dumps({
                "source": "SYSTEM",
                "type": "CHECKPOINT",
                "status": "DONE",
                "created_at": "2026-11-17T09:10:01Z",
                "input_tokens": 120000,
                "cache_read_tokens": 0,
                "output_tokens": 3500,
                "content": "# Resuming from automatic compaction"
            }) + "\n")
        print(json.dumps({
            "event": "result",
            "result": {
                "conversation_id": "__CONV_AUTO__",
                "status": "ERROR",
                "response": "",
                "error": 'Post "https://oauth2.googleapis.com/token": EOF',
                "finished_reason": "error"
            }
        }), flush=True)
        sys.exit(1)
    with open(tp, "a", encoding="utf-8") as tf:
        tf.write(json.dumps({
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-11-17T09:10:05Z",
            "input_tokens": 18000,
            "cache_read_tokens": 0,
            "output_tokens": 420,
            "content": "排查结论已完成",
            "tool_calls": []
        }) + "\n")
    print(json.dumps({
        "event": "result",
        "result": {
            "conversation_id": "__CONV_AUTO__",
            "status": "OK",
            "response": "排查结论已完成",
            "finished_reason": "stop"
        }
    }), flush=True)
"##;
        let script = template
            .replace("__BASE_DIR__", &base.to_string_lossy())
            .replace("__INV_A__", &inv_a.to_string_lossy())
            .replace("__INV_B__", &inv_b.to_string_lossy())
            .replace("__INV_C__", &inv_c.to_string_lossy())
            .replace("__CONV_CKPT__", conv_ckpt)
            .replace("__CONV_EARLY__", conv_early_eof)
            .replace("__CONV_AUTO__", conv_auto_ckpt);
        fs::write(&mock_bin, script).unwrap();
        let mut perms = fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_bin, perms).unwrap();

        for cid in [conv_ckpt, conv_early_eof, conv_auto_ckpt] {
            evict_persistent_agy_worker(cid);
        }

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let child_slot: TurnChildSlot = Arc::new(Mutex::new(None));
        let ws_str = ws.to_string_lossy().into_owned();

        // Scenario A: `/compact` writes CHECKPOINT DONE then hits oauth2 EOF -> succeeds in 1 attempt, no retry
        let out_a = run_agy_turn_cancellable_in_dir(
            AgyTurnRequest {
                requested_session_id: conv_ckpt.into(),
                workspace_dir: ws_str.clone(),
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "/compact".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[10, 10],
            false,
            Some(&base),
            Arc::clone(&cancel_flag),
            Arc::clone(&child_slot),
        );
        assert!(
            out_a.error_message.is_none(),
            "err_a: {:?}",
            out_a.error_message
        );
        assert_eq!(
            out_a.response_text.as_deref(),
            Some(COMPACT_CHECKPOINT_DONE_REPLY)
        );
        assert_eq!(
            fs::read_to_string(&inv_a).unwrap().lines().count(),
            1,
            "/compact after CHECKPOINT must execute only once"
        );

        // Scenario B: `/compact <args>` hits EOF before CHECKPOINT -> still capped at 1 attempt (never replays 5x)
        let out_b = run_agy_turn_cancellable_in_dir(
            AgyTurnRequest {
                requested_session_id: conv_early_eof.into(),
                workspace_dir: ws_str.clone(),
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "/compact 保留主题细节".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[10, 10],
            false,
            Some(&base),
            Arc::clone(&cancel_flag),
            Arc::clone(&child_slot),
        );
        assert_eq!(
            fs::read_to_string(&inv_b).unwrap().lines().count(),
            1,
            "/compact EOF before CHECKPOINT must NOT retry"
        );
        let err_b = out_b
            .error_message
            .expect("scenario B should surface friendly error");
        assert!(err_b.contains("执行 1 次"), "err_b={err_b}");

        // Scenario C: normal prompt hits mid-turn auto-compaction CHECKPOINT then EOF -> STILL retries and succeeds
        let out_c = run_agy_turn_cancellable_in_dir(
            AgyTurnRequest {
                requested_session_id: conv_auto_ckpt.into(),
                workspace_dir: ws_str.clone(),
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "帮我排查问题".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[10, 10],
            false,
            Some(&base),
            cancel_flag,
            child_slot,
        );
        assert!(
            out_c.error_message.is_none(),
            "err_c: {:?}",
            out_c.error_message
        );
        assert_eq!(out_c.response_text.as_deref(), Some("排查结论已完成"));
        assert_eq!(
            fs::read_to_string(&inv_c).unwrap().lines().count(),
            2,
            "normal prompt with mid-turn auto CHECKPOINT must still retry"
        );

        // Scenario D: load_session_transcript_in_dir resolves `/compact` + CHECKPOINT DONE cleanly
        let sess = SessionItem {
            id: conv_ckpt.into(),
            title: "Compact Test".into(),
            preview: String::new(),
            workspace: ws_str,
            updated_at: "2026-11-17 17:08".into(),
        };
        let tr = load_session_transcript_in_dir(Some(&base), &sess, "Gemini 4 Hydrogen (High)");
        assert!(
            !tr.is_turn_pending,
            "/compact after CHECKPOINT DONE must not stay pending"
        );
        assert_eq!(tr.context_tokens, 4076);
        let last_msg = tr
            .messages
            .last()
            .expect("compact turn assistant confirmation");
        assert_eq!(last_msg.role, MessageRole::Assistant);
        assert_eq!(last_msg.content, COMPACT_CHECKPOINT_DONE_REPLY);
        assert_eq!(
            crate::markdown::summarize_turn_for_outline("/compact", Some(&last_msg.content), 24),
            "上下文压缩检查点"
        );

        for cid in [conv_ckpt, conv_early_eof, conv_auto_ckpt] {
            evict_persistent_agy_worker(cid);
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn fx_rates_parsing_caching_formatting_and_subagent_token_rollup_work() {
        // 1. Parse open.er-api.com CNY JSON & format ¥100 amounts
        let er_json = r#"{
            "result": "success",
            "base_code": "CNY",
            "rates": {
                "USD": 0.149718,
                "JPY": 23.896499,
                "AUD": 0.222178,
                "TRY": 7.518797,
                "ARS": 232.012795
            }
        }"#;
        let snap1 = parse_cny_fx_json(er_json, 1_794_873_751).expect("parse er-api JSON");
        assert_eq!(format_cny_100_amount(snap1.usd), "14.97");
        assert_eq!(format_cny_100_amount(snap1.jpy), "2,390");
        assert_eq!(format_cny_100_amount(snap1.aud), "22.22");
        assert_eq!(format_cny_100_amount(snap1.try_rate), "751.9");
        assert_eq!(format_cny_100_amount(snap1.ars), "23,201");
        assert_eq!(format_cny_100_amount(0.0), "--");
        assert_eq!(format_foreign_100_to_cny(snap1.usd), "¥667.9");
        assert_eq!(format_foreign_100_to_cny(snap1.jpy), "¥4.18");
        assert_eq!(format_foreign_100_to_cny(snap1.aud), "¥450.1");
        assert_eq!(format_foreign_100_to_cny(snap1.try_rate), "¥13.30");
        assert_eq!(format_foreign_100_to_cny(snap1.ars), "¥0.431");
        assert_eq!(format_foreign_100_to_cny(0.0), "--");

        // 2. Parse jsdelivr fawazahmed0 currency-api fallback JSON
        let jsdelivr_json = r#"{
            "date": "2026-11-17",
            "cny": {
                "usd": 0.15,
                "jpy": 24.0,
                "aud": 0.22,
                "try": 7.5,
                "ars": 231.5
            }
        }"#;
        let snap2 = parse_cny_fx_json(jsdelivr_json, 1_794_900_000).expect("parse jsdelivr JSON");
        assert_eq!(format_cny_100_amount(snap2.usd), "15.00");
        assert_eq!(format_cny_100_amount(snap2.jpy), "2,400");
        assert!(parse_cny_fx_json(r#"{"rates":{"USD":0.0}}"#, 10).is_none());

        // 3. Cache roundtrip + subagent token rollup into parent session
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_fx_and_rollup_test_{uniq}"));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let cache_file = base.join("ratatui_fx_cache.json");
        save_fx_rates_cache_to_path(&cache_file, &snap1).unwrap();
        let loaded = load_fx_rates_cache_from_path(&cache_file).expect("load fx cache");
        assert_eq!(loaded, snap1);

        let db_path = base.join("conversation_summaries.db");
        {
            let conn = create_test_summaries_db(&db_path);
            insert_test_summary_row(&conn, "parent-main", "主会话", "file:///tmp/ws", "");
            conn.execute(
                "INSERT INTO conversation_summaries (
                    conversation_id, title, preview, step_count,
                    last_modified_time, workspace_uris, status, source,
                    project_id, agent_name, parent_conversation_id, nesting_depth
                 ) VALUES (
                    'subagent-img', '', '', 6,
                    '2026-11-17T10:00:00Z', '[\"file:///tmp/ws\"]', 'DONE', '',
                    '', 'image-generator', 'parent-main', 1
                 )",
                [],
            )
            .unwrap();
        }

        let p_logs = base.join("brain/parent-main/.system_generated/logs");
        let c_logs = base.join("brain/subagent-img/.system_generated/logs");
        fs::create_dir_all(&p_logs).unwrap();
        fs::create_dir_all(&c_logs).unwrap();
        fs::write(
            p_logs.join("transcript.jsonl"),
            r#"{"created_at":"2026-11-16T08:00:00Z","input_tokens":10000,"cache_read_tokens":80000,"output_tokens":2000}"#,
        )
        .unwrap();
        fs::write(
            c_logs.join("transcript.jsonl"),
            r#"{"created_at":"2026-11-17T08:00:00Z","input_tokens":5000,"cache_read_tokens":30000,"output_tokens":1000}"#,
        )
        .unwrap();

        let sessions = vec![SessionItem {
            id: "parent-main".into(),
            title: "主会话".into(),
            preview: String::new(),
            workspace: "/tmp/ws".into(),
            updated_at: "2026-11-17 10:00:00".into(),
        }];
        let summary = collect_token_usage_summary_in_dir(
            &base,
            &sessions,
            Some("parent-main"),
            "2026-11-17",
            "2026-11-11",
        );

        // Subagent tokens (36k) rolled into parent-main (92k) -> 128k, single ranked entry
        assert_eq!(summary.session_count, 1);
        assert_eq!(summary.per_session.len(), 1);
        assert_eq!(summary.per_session[0].session_id, "parent-main");
        assert_eq!(summary.per_session[0].totals.total(), 128_000);
        assert_eq!(summary.current_session.total(), 128_000);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn live_turn_activity_extracts_cli_checklist_tool_steps_results_and_subagents() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_live_steps_test_{uniq}"));
        let _ = fs::remove_dir_all(&base);
        let sid = "sess-main-live";
        let logs = base.join("brain").join(sid).join(".system_generated/logs");
        fs::create_dir_all(&logs).unwrap();

        let tlines = [
            r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\n实现执行步骤面板\n</USER_REQUEST>"}"#,
            r#"{"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","thinking":"先检查 ui.rs 中的等待卡片宽度与边框对齐","content":"正在核查等待区渲染代码。","tool_calls":[{"name":"update_steps","args":{"steps":"[{\"status\":\"done\",\"title\":\"解析 transcript 步骤\"},{\"status\":\"in_progress\",\"title\":\"渲染执行步骤卡片\"},{\"status\":\"pending\",\"title\":\"运行单测验证\"}]"}},{"name":"read_file","args":{"Path":"\"/tmp/proj/src/ui.rs\"","StartLine":"2610","EndLine":"2735"}},{"name":"edit_file","args":{"Path":"\"/tmp/proj/src/app.rs\""}},{"name":"run_command","args":{"toolSummary":"\"Run unit tests\""}}]}"#,
            r#"{"source":"MODEL","type":"GENERIC","status":"DONE","content":"OK"}"#,
            r#"{"source":"MODEL","type":"GENERIC","status":"DONE","content":"Showing lines 2610-2735 of 6904"}"#,
            r#"{"source":"MODEL","type":"GENERIC","status":"DONE","content":"Made 1 replacement in /tmp/proj/src/app.rs starting at line 10 (+2/-1 lines)."}"#,
            r#"{"source":"MODEL","type":"GENERIC","status":"DONE","content":"Command exited with code 0.\n88 passed"}"#,
            r#"{"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"run_command","args":{"toolSummary":"\"Clippy check\""}},{"name":"run_command","args":{"toolSummary":"\"Release build\""}}]}"#,
            r#"{"source":"MODEL","type":"GENERIC","status":"DONE","content":"Command exited with code 101.\nerror"}"#,
            r#"{"source":"MODEL","type":"GENERIC","status":"RUNNING","content":"Tool is running as a background task with task id: task-9"}"#,
        ]
        .join("\n");
        fs::write(logs.join("transcript.jsonl"), tlines).unwrap();

        let db_path = base.join("conversation_summaries.db");
        {
            let conn = create_test_summaries_db(&db_path);
            insert_test_summary_row(&conn, sid, "主工作会话", "file:///tmp/ws", "");
            conn.execute(
                "INSERT INTO conversation_summaries (
                    conversation_id, title, preview, step_count,
                    last_modified_time, workspace_uris, status, source,
                    project_id, agent_name, parent_conversation_id, nesting_depth
                 ) VALUES (
                    'sub-research', '', '', 7,
                    '2026-11-17T18:30:00Z', '[\"file:///tmp/ws\"]', 'DONE', '',
                    '', 'research', ?1, 1
                 )",
                params![sid],
            )
            .unwrap();
        }

        let act = extract_live_turn_activity_in_dir(
            &base,
            sid,
            "实现执行步骤面板",
            ExecutionMode::Auto,
            12,
        );
        assert_eq!(act.signature, (9, 7));
        assert_eq!(act.total_tool_count, 5);
        assert_eq!(act.checklist.len(), 3);
        assert_eq!(act.checklist[0].state, LiveStepState::Done);
        assert_eq!(act.checklist[1].state, LiveStepState::Running);
        assert_eq!(act.checklist[1].title, "渲染执行步骤卡片");
        assert_eq!(act.checklist[2].state, LiveStepState::Pending);

        assert_eq!(act.tool_steps.len(), 5);
        assert_eq!(act.tool_steps[0].tool_label, "Read");
        assert_eq!(act.tool_steps[0].detail, "src/ui.rs (L2610-L2735)");
        assert_eq!(act.tool_steps[0].state, LiveStepState::Done);

        assert_eq!(act.tool_steps[1].tool_label, "Edit");
        assert_eq!(act.tool_steps[1].detail, "src/app.rs");
        assert_eq!(act.tool_steps[1].result_note.as_deref(), Some("已替换"));

        assert_eq!(act.tool_steps[2].tool_label, "Bash");
        assert_eq!(act.tool_steps[2].detail, "Run unit tests");
        assert_eq!(act.tool_steps[2].state, LiveStepState::Done);
        assert_eq!(act.tool_steps[2].result_note.as_deref(), Some("exit 0"));

        assert_eq!(act.tool_steps[3].tool_label, "Bash");
        assert_eq!(act.tool_steps[3].state, LiveStepState::Failed);
        assert_eq!(act.tool_steps[3].result_note.as_deref(), Some("exit 101"));

        assert_eq!(act.tool_steps[4].tool_label, "Bash");
        assert_eq!(act.tool_steps[4].state, LiveStepState::Running);
        assert_eq!(act.tool_steps[4].result_note.as_deref(), Some("后台运行中"));

        assert!(act.latest_thinking.contains("排版") || act.latest_thinking.contains("ui.rs"));
        assert_eq!(act.latest_commentary, "正在核查等待区渲染代码。");
        assert_eq!(act.subagent_notes, vec!["research(7步)".to_string()]);
        assert!(act.local_progress.contains("子智能体已推进 7 步"));

        // Legacy companion identity parser remains intact for historical session filtering
        let agents_dir = base.join("custom_agents");
        fs::create_dir_all(&agents_dir).unwrap();
        fs::write(
            agents_dir.join("xiao-kui.md"),
            "---\nname: xiao-kui\ndescription: 自定义\nsubagent: true\nmainAgent: true\n---\n<!-- nickname: 小葵 -->\n",
        )
        .unwrap();
        assert_eq!(
            resolve_companion_agent_identity_in_dir(&agents_dir),
            ("xiao-kui".to_string(), "小葵".to_string())
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parse_agy_models_output_handles_spinner_json_and_dynamic_slugs() {
        let raw = "\r⠋ Fetching available models...\r⠙ Fetching available models...\r{\"conversation_id\":\"\",\"status\":\"SUCCESS\",\"response\":\"gemini-4-neon-high\\tGemini 4 Neon (High)\\n\",\"command\":{\"name\":\"models\",\"data\":{\"models\":[{\"id\":\"gemini-4-neon-high\",\"label\":\"Gemini 4 Neon (High)\"},{\"id\":\"gemini-4-neon-xhigh\",\"label\":\"Gemini 4 Neon (XHigh)\"},{\"id\":\"gemini-4-neon-medium\",\"label\":\"Gemini 4 Neon (Medium)\"},{\"id\":\"gemini-4-neon-low\",\"label\":\"Gemini 4 Neon (Low)\"},{\"id\":\"gemini-pro-orchestrator-neon\",\"label\":\"Orchestrator (Neon)\"},{\"id\":\"gemini-pro-orchestrator\",\"label\":\"Orchestrator (Carbon)\"},{\"id\":\"gemini-5-ultra-max\",\"label\":\"Gemini 5 Ultra (Max)\"}]}}}\n";
        let discovered = parse_agy_models_output(raw);
        assert_eq!(discovered.len(), 7);
        assert_eq!(
            model_display_to_agy_slug_with_discovered(&discovered, "Gemini 5 Ultra (Max)")
                .as_deref(),
            Some("gemini-5-ultra-max")
        );
        assert_eq!(
            model_display_to_agy_slug_with_discovered(&discovered, "Orchestrator (Neon)")
                .as_deref(),
            Some("gemini-pro-orchestrator-neon")
        );
        assert!(uses_gemini_quota("Orchestrator (Neon)"));
        assert!(uses_gemini_quota("Gemini 4 Neon (High)"));

        let catalog = build_model_catalog_with_discovered(
            &discovered,
            "Gemini 4 Neon (High)",
            "Gemini 4 Neon (High)",
        );
        let neon = catalog
            .iter()
            .find(|c| c.family == "Gemini 4 Neon")
            .expect("Gemini 4 Neon family");
        assert_eq!(neon.tiers, vec!["Low", "Medium", "High", "XHigh"]);
        assert_eq!(
            neon.compose_name(neon.default_tier_idx),
            "Gemini 4 Neon (High)"
        );

        let ultra = catalog
            .iter()
            .find(|c| c.family == "Gemini 5 Ultra")
            .expect("future model family auto-discovered");
        assert!(!ultra.has_multi_tiers);
        assert_eq!(ultra.compose_name(0), "Gemini 5 Ultra (Max)");
    }

    #[test]
    fn mock_agy_version_and_update_pipeline_refreshes_version_and_models() {
        use std::os::unix::fs::PermissionsExt;

        let base =
            std::env::temp_dir().join(format!("antigravity_mock_update_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let ver_file = base.join("version.txt");
        fs::write(&ver_file, "1.5.12\n").unwrap();

        let mock_bin = base.join("agy");
        let script = r#"#!/usr/bin/env python3
import json, pathlib, sys
ver_file = pathlib.Path(__file__).parent / "version.txt"
args = sys.argv[1:]
if args == ["--version"]:
    print(ver_file.read_text().strip())
elif args == ["update"]:
    ver_file.write_text("1.5.13\n")
    sys.stdout.write("\r⠋ Checking updates...\r\x1b[32m✓ Updated agy 1.5.12 -> 1.5.13\x1b[0m\n")
elif args == ["--output-format", "json", "models"]:
    payload = {
        "status": "SUCCESS",
        "command": {
            "name": "models",
            "data": {
                "models": [
                    {"id": "gemini-4-neon-high", "label": "Gemini 4 Neon (High)"},
                    {"id": "gemini-5-preview-high", "label": "Gemini 5 Preview (High)"}
                ]
            }
        }
    }
    sys.stdout.write("\r⠋ Fetching available models...\r" + json.dumps(payload) + "\n")
else:
    sys.stderr.write(f"unexpected args: {args}\n")
    sys.exit(2)
"#;
        fs::write(&mock_bin, script).unwrap();
        let mut perms = fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_bin, perms).unwrap();

        assert_eq!(
            detect_agy_version_with_bin(&mock_bin).as_deref(),
            Some("1.5.12")
        );

        let outcome = run_agy_update_with_bin(&mock_bin);
        assert!(outcome.ok, "detail={}", outcome.detail_message);
        assert_eq!(outcome.old_version.as_deref(), Some("1.5.12"));
        assert_eq!(outcome.new_version.as_deref(), Some("1.5.13"));
        assert_eq!(outcome.models_synced, 2);
        assert!(
            outcome.toast_text.contains("v1.5.13"),
            "toast={}",
            outcome.toast_text
        );
        assert!(
            outcome
                .detail_message
                .contains("Updated agy 1.5.12 -> 1.5.13")
        );
        assert!(!outcome.detail_message.contains('\x1b'));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn recovers_zero_step_transcript_session_and_persists_created_sessions() {
        let base = std::env::temp_dir().join(format!(
            "antigravity_recover_zero_step_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let db_path = base.join("conversation_summaries.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id text,
                title text NOT NULL DEFAULT '',
                preview text NOT NULL DEFAULT '',
                step_count integer NOT NULL DEFAULT 0,
                last_modified_time datetime NOT NULL,
                workspace_uris text NOT NULL,
                status text NOT NULL DEFAULT '',
                source text NOT NULL DEFAULT '',
                project_id text NOT NULL DEFAULT '',
                agent_name text NOT NULL DEFAULT '',
                parent_conversation_id text NOT NULL DEFAULT '',
                nesting_depth integer NOT NULL DEFAULT 0,
                battle_id text NOT NULL DEFAULT '',
                winning_conversation_id text NOT NULL DEFAULT '',
                not_fully_idle numeric NOT NULL DEFAULT false,
                killed numeric NOT NULL DEFAULT false,
                last_user_input_time datetime NOT NULL,
                last_user_input_step_index integer NOT NULL DEFAULT -1,
                app_data_dir text NOT NULL DEFAULT '',
                group_id text NOT NULL DEFAULT '',
                PRIMARY KEY (conversation_id)
            );",
        )
        .unwrap();

        let sid_vanished = "16fb5158-3d4c-453e-a7d1-3ecf007d8e04";
        let sid_empty_sys = "575818e5-8cbf-412a-8584-4731ed50102a";
        let ws_uri = encode_workspace_uris_json("/workspace/示例项目");
        conn.execute(
            "INSERT INTO conversation_summaries (conversation_id, title, step_count, last_modified_time, workspace_uris, source, last_user_input_time)
             VALUES (?1, '', 0, '0001-01-01 00:00:00+00:00', ?2, '', '0001-01-01 00:00:00+00:00')",
            params![sid_vanished, ws_uri],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries (conversation_id, title, step_count, last_modified_time, workspace_uris, source, last_user_input_time)
             VALUES (?1, '', 0, '0001-01-01 00:00:00+00:00', ?2, '', '0001-01-01 00:00:00+00:00')",
            params![sid_empty_sys, encode_workspace_uris_json("/tmp")],
        )
        .unwrap();
        drop(conn);

        // Put non-empty transcript on disk + custom title `"示例"` for the zeroed row
        let tx_dir = base
            .join("brain")
            .join(sid_vanished)
            .join(".system_generated/logs");
        fs::create_dir_all(&tx_dir).unwrap();
        fs::write(
            tx_dir.join("transcript.jsonl"),
            "{\"type\":\"USER_INPUT\",\"created_at\":\"2026-11-20T10:34:58Z\"}\n{\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"2026-11-20T10:46:51Z\"}\n",
        )
        .unwrap();
        let mut custom = BTreeMap::new();
        custom.insert(sid_vanished.to_string(), "示例".to_string());
        save_custom_session_titles_in_dir(&base, &custom).unwrap();

        // Also test creating a new session, then externally deleting its SQLite row before first message
        let created = create_session_in_dir(&base, "/workspace/示例项目", "新会话 2").unwrap();
        {
            let rw = Connection::open(&db_path).unwrap();
            rw.execute(
                "DELETE FROM conversation_summaries WHERE conversation_id = ?1",
                params![created.id],
            )
            .unwrap();
        }

        let loaded = load_sessions_from_db_with_repairs(&db_path, true).unwrap();
        assert_eq!(
            loaded.len(),
            2,
            "expected vanished + recreated session: {loaded:?}"
        );
        let s_zx = loaded
            .iter()
            .find(|s| s.id == sid_vanished)
            .expect("vanished 示例 session must be recovered");
        assert_eq!(s_zx.title, "示例");
        assert!(!s_zx.updated_at.starts_with("0001-01-01"));
        assert!(
            loaded
                .iter()
                .any(|s| s.id == created.id && s.title == "新会话 2")
        );
        assert!(!loaded.iter().any(|s| s.id == sid_empty_sys));

        // SQLite row was repaired with real step_count (> 0) and restored created row
        let check_conn = Connection::open(&db_path).unwrap();
        let repaired_steps: i64 = check_conn
            .query_row(
                "SELECT step_count FROM conversation_summaries WHERE conversation_id = ?1",
                params![sid_vanished],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(repaired_steps, 2);
        drop(check_conn);

        // Deleting removes it from created manifest too
        delete_session_in_dir(&base, &created.id).unwrap();
        let after_del = load_sessions_from_db_with_repairs(&db_path, false).unwrap();
        assert_eq!(after_del.len(), 1);
        assert_eq!(after_del[0].id, sid_vanished);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn session_cli_args_and_default_terminal_spec_work() {
        assert_eq!(
            build_session_cli_args(Some("abc-123"), true),
            vec!["--conversation".to_string(), "abc-123".to_string()]
        );
        assert!(build_session_cli_args(Some("abc-123"), false).is_empty());
        assert!(build_session_cli_args(None, true).is_empty());

        let kde_cfg = r#"
[ColorEffects:Disabled]
Color=56,56,56

[General]
TerminalApplication=alacritty
font=LXGW WenKai,10,-1,5,50,0,0,0,0,0
"#;
        assert_eq!(
            parse_kde_default_terminal(kde_cfg).as_deref(),
            Some("alacritty")
        );
        assert_eq!(
            parse_kde_default_terminal("[Other]\nTerminalApplication=xterm"),
            None
        );

        let agy_bin = Path::new("/usr/local/bin/agy");
        let resume_args = vec!["--conversation".to_string(), "cid-9".to_string()];

        let (k_bin, k_args) =
            default_terminal_command_spec("konsole", "/tmp/ws", agy_bin, &resume_args);
        assert_eq!(k_bin, "konsole");
        assert_eq!(
            k_args,
            vec![
                "--workdir",
                "/tmp/ws",
                "-e",
                "/usr/local/bin/agy",
                "--conversation",
                "cid-9"
            ]
        );

        let (_, a_args) =
            default_terminal_command_spec("/usr/bin/alacritty", "/tmp/ws", agy_bin, &resume_args);
        assert_eq!(
            a_args,
            vec![
                "--working-directory",
                "/tmp/ws",
                "-e",
                "/usr/local/bin/agy",
                "--conversation",
                "cid-9"
            ]
        );

        let (_, xdg_args) =
            default_terminal_command_spec("xdg-terminal-exec", "/tmp/ws", agy_bin, &resume_args);
        assert_eq!(
            xdg_args,
            vec!["/usr/local/bin/agy", "--conversation", "cid-9"]
        );

        // Logged-in account parsing & recent log fallback
        let log_sample = "\
I1123 18:06:50.364866 1 server_oauth.go:221] applyAuthResult: email=first@example.com, authMethod=consumer
I1123 18:07:10.123456 1 server_oauth.go:226] OAuth: authenticated successfully as active.user@gmail.com
";
        assert_eq!(
            parse_logged_in_account_from_log(log_sample).as_deref(),
            Some("active.user@gmail.com")
        );
        assert_eq!(parse_logged_in_account_from_log("no auth info here"), None);

        let base = std::env::temp_dir().join(format!(
            "ratatui_anticli_account_detect_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let log_dir = base.join("log");
        fs::create_dir_all(&log_dir).unwrap();
        fs::write(base.join("cli.log"), "version check without auth\n").unwrap();
        fs::write(
            log_dir.join("cli-20261123_180000.log"),
            "I1123 18:00:00 1 server_oauth.go:221] applyAuthResult: email=fallback.user@gmail.com, authMethod=consumer\n",
        )
        .unwrap();
        assert_eq!(
            detect_logged_in_account_in_dir(&base).as_deref(),
            Some("fallback.user@gmail.com")
        );

        // Orchestrator settings.json round-trip preserving existing keys
        let settings_path = base.join("settings.json");
        fs::write(
            &settings_path,
            r#"{"model":"Orchestrator (Neon)","uiTheme":"light"}"#,
        )
        .unwrap();
        let initial_orch = load_orchestrator_config_from_path(&settings_path);
        assert_eq!(initial_orch.planner, "Gemini 4 Neon (High)");
        let custom_orch = OrchestratorConfig {
            planner: "Gemini 4 Neon (XHigh)".into(),
            executor: "Gemini 3.8 Flash (Medium)".into(),
        };
        save_orchestrator_config_to_path(&settings_path, &custom_orch).unwrap();
        let loaded_orch = load_orchestrator_config_from_path(&settings_path);
        assert_eq!(loaded_orch, custom_orch);
        let raw_saved = fs::read_to_string(&settings_path).unwrap();
        assert!(raw_saved.contains("\"uiTheme\": \"light\""));
        assert!(raw_saved.contains("\"planner\": \"Gemini 4 Neon (XHigh)\""));
        assert!(raw_saved.contains("\"executor\": \"Gemini 3.8 Flash (Medium)\""));
        let override_json = custom_orch.to_settings_override_json();
        assert!(override_json.contains("\"orchestrator\""));
        assert!(override_json.contains("\"Gemini 4 Neon (XHigh)\""));

        // Top config helpers materialize GEMINI.md / skills / HUMAN.md cleanly without overwriting existing content
        let cfg_dir = base.join("config");
        let rules_p = ensure_global_rules_in_dir(&cfg_dir).unwrap();
        let skills_p = ensure_global_skills_dir_in_dir(&cfg_dir).unwrap();
        let human_p = ensure_human_profile_in_dir(&cfg_dir).unwrap();
        assert!(rules_p.is_file());
        assert!(skills_p.is_dir());
        assert!(human_p.is_file());
        fs::write(&human_p, "# Custom Profile\n").unwrap();
        let human_p2 = ensure_human_profile_in_dir(&cfg_dir).unwrap();
        assert_eq!(fs::read_to_string(&human_p2).unwrap(), "# Custom Profile\n");

        // Collapsed workspaces persistence round-trip
        let collapsed_p = base.join("ratatui_collapsed_workspaces.json");
        assert!(read_collapsed_workspaces_from_path(&collapsed_p).is_empty());
        let mut collapsed_set = HashSet::new();
        collapsed_set.insert("/mnt/mydata/Antigravity".to_string());
        collapsed_set.insert("/workspace/示例项目".to_string());
        write_collapsed_workspaces_to_path(&collapsed_p, &collapsed_set).unwrap();
        let reloaded_collapsed = read_collapsed_workspaces_from_path(&collapsed_p);
        assert_eq!(reloaded_collapsed, collapsed_set);

        // Archived session IDs persistence round-trip
        let archived_p = base.join("ratatui_archived_sessions.json");
        assert!(read_archived_session_ids_from_path(&archived_p).is_empty());
        let mut archived_set = HashSet::new();
        archived_set.insert("sess-arch-1".to_string());
        archived_set.insert("sess-arch-2".to_string());
        write_archived_session_ids_to_path(&archived_p, &archived_set).unwrap();
        assert_eq!(
            read_archived_session_ids_from_path(&archived_p),
            archived_set
        );

        // ArchiveStore virtual folders + legacy array migration + normalization
        let mut store = read_archive_store_from_path(&archived_p);
        assert_eq!(store.archived_ids.len(), 2);
        assert!(store.folders.is_empty());
        assert!(store.session_folders.is_empty());

        store.folders = vec![
            "  工作归档  ".to_string(),
            "".to_string(),
            "工作归档".to_string(),
            "学习笔记".to_string(),
        ];
        store
            .session_folders
            .insert("sess-arch-1".to_string(), "工作归档".to_string());
        store
            .session_folders
            .insert("sess-stale".to_string(), "工作归档".to_string());
        store
            .session_folders
            .insert("sess-arch-2".to_string(), "隐式新建".to_string());
        write_archive_store_to_path(&archived_p, &store).unwrap();

        let reloaded_store = read_archive_store_from_path(&archived_p);
        assert_eq!(
            reloaded_store.folders,
            vec![
                "工作归档".to_string(),
                "学习笔记".to_string(),
                "隐式新建".to_string()
            ]
        );
        assert_eq!(
            reloaded_store
                .session_folders
                .get("sess-arch-1")
                .map(String::as_str),
            Some("工作归档")
        );
        assert_eq!(
            reloaded_store
                .session_folders
                .get("sess-arch-2")
                .map(String::as_str),
            Some("隐式新建")
        );
        assert!(!reloaded_store.session_folders.contains_key("sess-stale"));
        assert_eq!(
            read_archived_session_ids_from_path(&archived_p),
            archived_set
        );

        // Per-session model map persistence & raw slug resolution
        let sm_p = base.join("ratatui_session_models.json");
        assert!(read_session_models_from_path(&sm_p).is_empty());
        let mut sm_map = HashMap::new();
        sm_map.insert("sess-orch".to_string(), "Orchestrator (Neon)".to_string());
        sm_map.insert("sess-neon".to_string(), "Gemini 4 Neon (High)".to_string());
        write_session_models_to_path(&sm_p, &sm_map).unwrap();
        assert_eq!(read_session_models_from_path(&sm_p), sm_map);
        assert_eq!(
            resolve_model_slug_to_display("gemini-pro-orchestrator-neon").as_deref(),
            Some("Orchestrator (Neon)")
        );
        assert_eq!(
            resolve_model_slug_to_display("gemini-4-neon-high").as_deref(),
            Some("Gemini 4 Neon (High)")
        );
        assert_eq!(
            resolve_model_slug_to_display("gemini-flash-worker-agy"),
            None
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn btw_side_question_uses_skip_permissions_plan_mode_retries_transient_eof_and_ignores_stderr_warnings()
     {
        use std::os::unix::fs::PermissionsExt;

        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_btw_test_{uniq}"));
        let _ = fs::remove_dir_all(&base);
        let btw_ws = base.join("btw_ws");
        let add_dir_ws = base.join("project_ws");
        fs::create_dir_all(&btw_ws).unwrap();
        fs::create_dir_all(&add_dir_ws).unwrap();

        let make_exec = |name: &str, body: &str| {
            let p = base.join(name);
            fs::write(&p, body).unwrap();
            let mut perms = fs::metadata(&p).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&p, perms).unwrap();
            p
        };

        // 1 & 2. Verify CLI flags (has --dangerously-skip-permissions + --mode plan, no --disable-slash-commands)
        //        and normal JSON `result` response succeeds.
        let argv_log = base.join("argv.json");
        let ok_script = format!(
            "#!/usr/bin/env python3\nimport json, sys\nwith open({argv_log:?}, 'w') as f:\n    json.dump(sys.argv[1:], f)\nprint(json.dumps({{'event':'init','conversation_id':'btw-temp-1'}}))\nprint(json.dumps({{'event':'result','conversation_id':'btw-temp-1','result':{{'status':'SUCCESS','response':'已只读确认。'}}}}))\n",
            argv_log = argv_log.to_string_lossy()
        );
        let ok_bin = make_exec("mock_btw_ok.py", &ok_script);
        let req = BtwRequest {
            workspace_dir: add_dir_ws.to_string_lossy().into_owned(),
            model_display: "Gemini 4 Neon (High)".into(),
            orchestrator_settings_json: None,
            prompt: "当前逻辑安全吗？".into(),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let slot: TurnChildSlot = Arc::new(Mutex::new(None));
        let out_ok = run_btw_side_question_with_options(
            req.clone(),
            &ok_bin,
            &btw_ws,
            &[10],
            false,
            cancel,
            slot,
        );
        assert_eq!(out_ok.response_text.as_deref(), Some("已只读确认。"));
        assert!(out_ok.error_message.is_none(), "{:?}", out_ok.error_message);

        let argv: Vec<String> =
            serde_json::from_str(&fs::read_to_string(&argv_log).unwrap()).unwrap();
        assert!(
            argv.contains(&"--dangerously-skip-permissions".to_string()),
            "argv={argv:?}"
        );
        assert!(
            argv.windows(2).any(|w| w == ["--mode", "plan"]),
            "expected --mode plan in argv={argv:?}"
        );
        assert!(
            argv.windows(2)
                .any(|w| w == ["--output-format", "stream-json"]),
            "expected --output-format stream-json in argv={argv:?}"
        );
        assert!(
            argv.windows(2)
                .any(|w| w == ["--add-dir", add_dir_ws.to_string_lossy().as_ref()]),
            "expected --add-dir in argv={argv:?}"
        );
        assert!(
            argv.windows(2)
                .any(|w| w == ["--model", "gemini-4-neon-high"]),
            "expected --model in argv={argv:?}"
        );
        assert!(
            argv.iter().any(|a| a == "-p=当前逻辑安全吗？"),
            "expected tight -p= prompt in argv={argv:?}"
        );
        assert!(
            !argv.contains(&"--disable-slash-commands".to_string()),
            "must NOT pass --disable-slash-commands in argv={argv:?}"
        );

        // 3. Transient EOF on attempt 1 automatically retries attempt 2 and succeeds.
        let count_file = base.join("retry_count.txt");
        let retry_script = format!(
            "#!/usr/bin/env python3\nimport json, pathlib, sys\np = pathlib.Path({count_file:?})\nn = int(p.read_text()) + 1 if p.exists() else 1\np.write_text(str(n))\nif n == 1:\n    sys.stderr.write('stream failed: EOF\\n')\n    sys.exit(1)\nprint(json.dumps({{'event':'result','conversation_id':'btw-temp-2','result':{{'status':'SUCCESS','response':'重试后回答成功'}}}}))\n",
            count_file = count_file.to_string_lossy()
        );
        let retry_bin = make_exec("mock_btw_retry.py", &retry_script);
        let out_retry = run_btw_side_question_with_options(
            req.clone(),
            &retry_bin,
            &btw_ws,
            &[10],
            false,
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(None)),
        );
        assert_eq!(out_retry.response_text.as_deref(), Some("重试后回答成功"));
        assert!(
            out_retry.error_message.is_none(),
            "{:?}",
            out_retry.error_message
        );
        assert_eq!(fs::read_to_string(&count_file).unwrap().trim(), "2");

        // 4. Non-JSON failure with only `warning:` on stderr falls back to exit-code error rather than warning noise.
        let warn_script = "#!/usr/bin/env python3\nimport sys\nsys.stderr.write('warning: --mode plan has no effect while slash command expansion is disabled.\\n')\nsys.exit(2)\n";
        let warn_bin = make_exec("mock_btw_warn_only.py", warn_script);
        let out_warn = run_btw_side_question_with_options(
            req,
            &warn_bin,
            &btw_ws,
            &[],
            false,
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(None)),
        );
        assert!(out_warn.response_text.is_none());
        let err_msg = out_warn
            .error_message
            .expect("expected fallback error message");
        assert!(
            err_msg.contains("`/btw` 未返回回答（退出码 Some(2)）"),
            "err={err_msg}"
        );
        assert!(!err_msg.contains("warning:"), "err={err_msg}");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn ask_question_hook_registration_and_unix_socket_bridge_work() {
        let base = std::env::temp_dir().join(format!(
            "rt_ask_{:x}_{:x}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| (d.as_nanos() & 0xffff_ffff) as u32)
                .unwrap_or(0)
        ));
        fs::create_dir_all(&base).unwrap();

        // 1. ensure_ask_question_hook_in_path preserves existing hook keys & is idempotent
        let hooks_p = base.join("hooks.json");
        fs::write(&hooks_p, "{\n  \"existing-user-hook\": {\"Stop\": []}\n}\n").unwrap();
        let fake_exe = base.join("ratatui-anticli");
        ensure_ask_question_hook_in_path(&hooks_p, &fake_exe).unwrap();
        ensure_ask_question_hook_in_path(&hooks_p, &fake_exe).unwrap();
        let hooks_val: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&hooks_p).unwrap()).unwrap();
        assert!(hooks_val.get("existing-user-hook").is_some());
        let cmd_val =
            hooks_val["ratatui-anticli-ask-question"]["PreToolUse"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap();
        assert_eq!(cmd_val, format!("{} --ask-hook-bridge", fake_exe.display()));

        // 2. Without RATATUI_ANTICLI_ASK_SOCK, bridge passes through with `allow` immediately
        let hook_stdin = serde_json::json!({
            "hookEventName": "PreToolUse",
            "conversationId": "conv-ask-1",
            "toolCall": {
                "id": "call_123",
                "name": "ask_question",
                "args": {
                    "questions": [
                        {"question": "Pick DB", "options": ["SQLite", "Postgres"], "is_multi_select": false}
                    ]
                }
            }
        })
        .to_string();
        assert_eq!(
            run_ask_hook_bridge_with_sock(&hook_stdin, None, Some("sess-ui-1")),
            "{\"decision\":\"allow\"}"
        );

        // 3. With active AskQuestionBridgeServer, bridge delivers question to UI receiver & formats user answer
        let (server, rx) = AskQuestionBridgeServer::start_in_dir(&base).unwrap();
        let sock_copy = server.sock_path().to_path_buf();
        let sock_verify = sock_copy.clone();
        let stdin_copy = hook_stdin.clone();
        let bridge_handle = thread::spawn(move || {
            run_ask_hook_bridge_with_sock(&stdin_copy, Some(&sock_copy), Some("sess-ui-1"))
        });

        let incoming = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(incoming.request.session_id, "sess-ui-1");
        assert_eq!(incoming.request.conversation_id, "conv-ask-1");
        assert_eq!(incoming.request.questions.len(), 1);
        assert_eq!(incoming.request.questions[0].question, "Pick DB");
        assert_eq!(
            incoming.request.questions[0].options,
            vec!["SQLite".to_string(), "Postgres".to_string()]
        );

        incoming
            .reply_tx
            .send(AskBridgeResponse {
                cancelled: false,
                answers: vec![AgentQuestionAnswer {
                    question: "Pick DB".to_string(),
                    selected: vec!["Postgres".to_string()],
                }],
            })
            .unwrap();

        let decision_raw = bridge_handle.join().unwrap();
        let decision_val: serde_json::Value = serde_json::from_str(&decision_raw).unwrap();
        assert_eq!(decision_val["decision"].as_str(), Some("deny"));
        let reason = decision_val["reason"].as_str().unwrap();
        assert!(reason.contains(RATATUI_ASK_ANSWER_PREFIX));
        assert!(reason.contains("Q1 (Pick DB): Postgres"));

        // 4. Transcript step recognizer marks answered ask_question steps as Done (not Failed)
        let (st, note) = summarize_tool_result_step(
            "ERROR",
            &format!("tool call denied by pre-tool hook: {reason}"),
        );
        assert_eq!(st, LiveStepState::Done);
        assert_eq!(note.as_deref(), Some("已提交选择"));

        drop(server);
        assert!(!sock_verify.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn reap_expired_persistent_agy_workers_evicts_stale_and_keeps_fresh() {
        use std::os::unix::fs::PermissionsExt;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| (d.as_nanos() & 0xffff_ffff) as u32)
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("rt_reap_pool_{:x}_{:x}", std::process::id(), nonce));
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();

        let mock_bin = base.join("mock_warm_agy.py");
        let script = "#!/usr/bin/env python3\nimport sys\nfor _ in sys.stdin:\n    pass\n";
        fs::write(&mock_bin, script).unwrap();
        let mut perms = fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_bin, perms).unwrap();

        let ws_str = ws.to_string_lossy().into_owned();
        let stale_id = format!("conv-reap-stale-{:x}-{:x}", std::process::id(), nonce);
        let fresh_id = format!("conv-reap-fresh-{:x}-{:x}", std::process::id(), nonce);

        // 1. Isolated pool verification with short TTL (works regardless of system uptime)
        let iso_pool: Mutex<HashMap<String, PersistentAgyWorker>> = Mutex::new(HashMap::new());
        let mut iso_stale = PersistentAgyWorker::spawn(
            &mock_bin,
            Some(&stale_id),
            Some(&stale_id),
            &ws_str,
            &[],
            None,
            ExecutionMode::Auto,
            None,
        )
        .expect("spawn iso stale");
        let iso_stale_child = Arc::clone(&iso_stale.child);
        iso_stale.last_used = Instant::now()
            .checked_sub(Duration::from_secs(2))
            .unwrap_or_else(Instant::now);

        let iso_fresh = PersistentAgyWorker::spawn(
            &mock_bin,
            Some(&fresh_id),
            Some(&fresh_id),
            &ws_str,
            &[],
            None,
            ExecutionMode::Auto,
            None,
        )
        .expect("spawn iso fresh");
        {
            let mut guard = iso_pool.lock().unwrap();
            guard.insert(stale_id.clone(), iso_stale);
            guard.insert(fresh_id.clone(), iso_fresh);
        }
        let alive_before = alive_worker_ids_in_pool(&iso_pool);
        assert!(alive_before.contains(&stale_id));
        assert!(alive_before.contains(&fresh_id));

        let iso_reaped = reap_expired_workers_in_pool(&iso_pool, Duration::from_millis(500));
        assert_eq!(iso_reaped, vec![stale_id.clone()]);
        assert!(
            iso_stale_child
                .lock()
                .unwrap()
                .try_wait()
                .unwrap()
                .is_some(),
            "reaped stale worker process must be terminated outside lock"
        );
        let alive_after = alive_worker_ids_in_pool(&iso_pool);
        assert!(!alive_after.contains(&stale_id));
        assert!(alive_after.contains(&fresh_id));
        if let Some(mut rem) = iso_pool.lock().unwrap().remove(&fresh_id) {
            let _ = rem.shutdown();
        }

        // 2. Global PERSISTENT_AGY_POOL public API verification with 600s TTL backdating
        if let Some(expired_ts) =
            Instant::now().checked_sub(PERSISTENT_WORKER_IDLE_TTL + Duration::from_secs(5))
        {
            let w_stale = PersistentAgyWorker::spawn(
                &mock_bin,
                Some(&stale_id),
                Some(&stale_id),
                &ws_str,
                &[],
                None,
                ExecutionMode::Auto,
                None,
            )
            .expect("spawn global stale");
            let global_stale_child = Arc::clone(&w_stale.child);
            let w_fresh = PersistentAgyWorker::spawn(
                &mock_bin,
                Some(&fresh_id),
                Some(&fresh_id),
                &ws_str,
                &[],
                None,
                ExecutionMode::Auto,
                None,
            )
            .expect("spawn global fresh");
            return_persistent_worker(stale_id.clone(), w_stale);
            return_persistent_worker(fresh_id.clone(), w_fresh);
            {
                let mut pool = persistent_agy_pool().lock().unwrap();
                if let Some(w) = pool.get_mut(&stale_id) {
                    w.last_used = expired_ts;
                }
            }
            let global_alive_before = alive_persistent_agy_worker_ids();
            assert!(global_alive_before.contains(&stale_id));
            assert!(global_alive_before.contains(&fresh_id));

            let reaped = reap_expired_persistent_agy_workers();
            assert!(reaped.contains(&stale_id));
            assert!(!reaped.contains(&fresh_id));
            assert!(
                global_stale_child
                    .lock()
                    .unwrap()
                    .try_wait()
                    .unwrap()
                    .is_some()
            );
            let global_alive_after = alive_persistent_agy_worker_ids();
            assert!(!global_alive_after.contains(&stale_id));
            assert!(global_alive_after.contains(&fresh_id));
            evict_persistent_agy_worker(&fresh_id);
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn hooks_json_corrupt_or_non_object_never_clobbers_and_bom_and_spaces_work() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_hooks_safety_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();

        let exe = base.join("my dir/it's ratatui-anticli");
        assert_eq!(
            shell_quote_posix_path(&exe),
            format!("'{}'", exe.to_string_lossy().replace('\'', "'\\''"))
        );
        assert_eq!(
            shell_quote_posix_path(Path::new("/usr/local/bin/ratatui-anticli")),
            "/usr/local/bin/ratatui-anticli"
        );

        // resolve_hook_target_exe rejects test binaries under target/*/deps and prefers prod install
        assert!(
            resolve_hook_target_exe(
                Path::new("/repo/target/debug/deps/ratatui_anticli-1234"),
                None
            )
            .is_none()
        );
        let prod_fake = base.join("prod_bin");
        atomic_write_bytes(&prod_fake, b"bin").unwrap();
        assert_eq!(
            resolve_hook_target_exe(
                Path::new("/repo/target/debug/ratatui-anticli"),
                Some(&prod_fake)
            ),
            Some(prod_fake.clone())
        );

        // 1. Corrupt JSON (comments / truncated) returns InvalidData and preserves bytes verbatim
        let corrupt_path = base.join("corrupt_hooks.json");
        let corrupt_bytes = b"{ /* comment */ \"custom\": [1, 2, ";
        atomic_write_bytes(&corrupt_path, corrupt_bytes).unwrap();
        let err = ensure_ask_question_hook_in_path(&corrupt_path, &exe).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&corrupt_path).unwrap(), corrupt_bytes);

        // 2. Non-object JSON root (`[]`) returns InvalidData and preserves bytes verbatim
        let arr_path = base.join("array_hooks.json");
        let arr_bytes = b"[{\"existing\": true}]\n";
        atomic_write_bytes(&arr_path, arr_bytes).unwrap();
        let err = ensure_ask_question_hook_in_path(&arr_path, &exe).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&arr_path).unwrap(), arr_bytes);

        // 3. Valid UTF-8 BOM JSON preserves existing user hook and inserts quoted bridge command
        let bom_path = base.join("bom_hooks.json");
        let bom_content =
            "\u{FEFF}{\"user-custom-hook\":{\"PreToolUse\":[{\"matcher\":\"bash\"}]}}\n";
        atomic_write_bytes(&bom_path, bom_content.as_bytes()).unwrap();
        ensure_ask_question_hook_in_path(&bom_path, &exe).unwrap();
        let parsed: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&bom_path).unwrap()).unwrap();
        assert!(parsed.get("user-custom-hook").is_some());
        let cmd_str =
            parsed["ratatui-anticli-ask-question"]["PreToolUse"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap();
        assert_eq!(
            cmd_str,
            format!("{} --ask-hook-bridge", shell_quote_posix_path(&exe))
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn atomic_write_bytes_concurrent_threads_leave_no_tmp_and_valid_json() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_atomic_conc_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let target = base.join("shared.json");

        let mut handles = Vec::new();
        for tid in 0..8usize {
            let p = target.clone();
            handles.push(thread::spawn(move || {
                for iter in 0..25usize {
                    let payload = serde_json::json!({
                        "thread": tid,
                        "iter": iter,
                        "data": "并发原子写验证"
                    });
                    save_json_atomic(&p, &payload).expect("concurrent save_json_atomic");
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let raw = fs::read_to_string(&target).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&raw).expect("valid final JSON");
        assert_eq!(parsed["data"], "并发原子写验证");

        let leftovers: Vec<_> = fs::read_dir(&base)
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| name.contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn run_command_output_with_timeout_kills_hung_process_group() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 5"]);
        let started = Instant::now();
        let err = run_command_output_with_timeout(&mut cmd, Duration::from_millis(120))
            .expect_err("hung process must time out");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "timeout took too long: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn transcript_incremental_tailer_handles_appends_partial_lines_reset_and_truncation() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_tailer_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let sid = "sess-tailer";
        let tpath = transcript_path_in_dir(&base, sid);
        fs::create_dir_all(tpath.parent().unwrap()).unwrap();

        let line1 = r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","content":"first"}"#;
        let line2 = r#"{"source":"MODEL","type":"PLANNER_RESPONSE","thinking":"思考中","content":"读取","tool_calls":[{"name":"read_file","args":{"Path":"/tmp/a.rs"}}]}"#;
        fs::write(&tpath, format!("{line1}\n{line2}\n")).unwrap();

        let act1 = extract_live_turn_activity_in_dir(&base, sid, "first", ExecutionMode::Auto, 1);
        assert_eq!(act1.tool_steps.len(), 1);
        assert_eq!(act1.tool_steps[0].state, LiveStepState::Running);

        // Append partial JSON line without newline -> must keep previous state intact
        let line3_full = r#"{"source":"MODEL","type":"GENERIC","status":"DONE","content":"ok"}"#;
        let split_at = 20;
        {
            let mut f = OpenOptions::new().append(true).open(&tpath).unwrap();
            f.write_all(&line3_full.as_bytes()[..split_at]).unwrap();
        }
        let act2 = extract_live_turn_activity_in_dir(&base, sid, "first", ExecutionMode::Auto, 2);
        assert_eq!(act2.tool_steps.len(), 1);
        assert_eq!(act2.tool_steps[0].state, LiveStepState::Running);

        // Complete the trailing line -> transitions to Done cleanly
        {
            let mut f = OpenOptions::new().append(true).open(&tpath).unwrap();
            f.write_all(&line3_full.as_bytes()[split_at..]).unwrap();
            f.write_all(b"\n").unwrap();
        }
        let act3 = extract_live_turn_activity_in_dir(&base, sid, "first", ExecutionMode::Auto, 3);
        assert_eq!(act3.tool_steps.len(), 1);
        assert_eq!(act3.tool_steps[0].state, LiveStepState::Done);

        // Append a new USER_INPUT turn -> resets previous turn tool steps
        let line4 = r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","content":"second"}"#;
        let line5 = r#"{"source":"MODEL","type":"PLANNER_RESPONSE","content":"","tool_calls":[{"name":"run_command","args":{"CommandLine":"cargo test"}}]}"#;
        {
            let mut f = OpenOptions::new().append(true).open(&tpath).unwrap();
            f.write_all(format!("{line4}\n{line5}\n").as_bytes())
                .unwrap();
        }
        let act4 = extract_live_turn_activity_in_dir(&base, sid, "second", ExecutionMode::Auto, 4);
        assert_eq!(act4.tool_steps.len(), 1);
        assert!(act4.tool_steps[0].detail.contains("cargo test"));

        // Truncate/rewrite file shorter -> cursor resets cleanly from offset 0
        fs::write(&tpath, format!("{line1}\n")).unwrap();
        let act5 = extract_live_turn_activity_in_dir(&base, sid, "first", ExecutionMode::Auto, 5);
        assert!(act5.tool_steps.is_empty());

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn host_ipc_client_unix_socket_roundtrip_delivers_actions_settings_and_window_state() {
        let sock_path = std::env::temp_dir().join(format!(
            "ratatui_host_ipc_test_{}_{}.sock",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_file(&sock_path);
        let listener = std::os::unix::net::UnixListener::bind(&sock_path).unwrap();
        let (state_tx, state_rx) = mpsc::channel::<bool>();

        let srv_handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let reader_stream = stream.try_clone().unwrap();
            let mut lines = BufReader::new(reader_stream).lines();
            let l1: serde_json::Value =
                serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            let l2: serde_json::Value =
                serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            let l3: serde_json::Value =
                serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            assert_eq!(l1["type"], "window_action");
            assert_eq!(l1["action"], "minimize");
            assert_eq!(l2["type"], "ui_settings");
            assert_eq!(l3["type"], "modal");
            assert_eq!(l3["active"], true);
            stream
                .write_all(b"{\"type\":\"window_state\",\"maximized\":true}\n")
                .unwrap();
            stream.flush().unwrap();
        });

        let client = HostIpcClient::connect_to_path(&sock_path, move |is_max| {
            let _ = state_tx.send(is_max);
        })
        .unwrap();
        assert!(client.send_window_action(1, "minimize"));
        assert!(client.send_ui_settings(&UiSettings::default()));
        assert!(client.send_modal_overlay_json(&serde_json::json!({"active": true, "col": 5})));

        srv_handle.join().unwrap();
        let got_max = state_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(got_max);

        let _ = fs::remove_file(&sock_path);
    }
}
