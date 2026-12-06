use crate::runtime::json_store::current_discovered_models;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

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

pub(crate) fn standard_effort_rank(tier: &str) -> Option<u8> {
    match tier.to_ascii_lowercase().as_str() {
        "low" => Some(0),
        "medium" => Some(1),
        "high" => Some(2),
        "xhigh" => Some(3),
        "max" => Some(4),
        _ => None,
    }
}

pub(crate) fn static_baseline_model_catalog() -> Vec<ModelFamilySpec> {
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
