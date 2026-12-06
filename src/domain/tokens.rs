use crate::app::ChatMessage;
use crate::domain::session::TranscriptStamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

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

pub struct SessionTranscript {
    pub messages: Vec<ChatMessage>,
    pub model_name: String,
    pub context_tokens: u64,
    pub token_speed_tps: Option<f64>,
    pub is_turn_pending: bool,
    pub stamp: Option<TranscriptStamp>,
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

pub(crate) fn format_u64_commas(n: u64) -> String {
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
