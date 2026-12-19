use crate::runtime::json_store::current_discovered_models;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFamilySpec {
    pub family: String,
    pub tiers: Vec<String>,
    pub default_tier_idx: usize,
    pub has_multi_tiers: bool,
}

impl ModelFamilySpec {
    pub fn compose_name(&self, tier_idx: usize) -> String {
        if self.tiers.is_empty() {
            self.family.clone()
        } else {
            format!(
                "{} ({})",
                self.family,
                self.tiers[tier_idx.min(self.tiers.len() - 1)]
            )
        }
    }

    pub fn tier_label(&self, tier_idx: usize) -> &str {
        self.tiers
            .get(tier_idx.min(self.tiers.len().saturating_sub(1)))
            .map_or("默认", String::as_str)
    }
}

pub fn tier_description(tier: &str) -> &'static str {
    match tier {
        "None" => "极速直出 · 关闭深度思考",
        "Low" => "轻量极速 · 低延迟省配额",
        "Medium" => "日常均衡 · 速度与质量兼顾",
        "High" => "深度推理 · 适合复杂代码与架构",
        "XHigh" | "Max" => "极限推演 · 最高推理算力预算",
        "Thinking" => "专项思维链 · 固定单挡模式",
        "Neon" | "Carbon" | "Argon" | "Helium" | "Hydrogen" | "Opus 5.5" => "多智能体编排模型挡位",
        _ => "标准推理挡位",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredAgyModel {
    pub id: String,
    pub label: String,
}

pub fn clean_cli_terminal_output(raw: &str) -> String {
    let (mut no_ansi, bytes, mut i) = (String::with_capacity(raw.len()), raw.as_bytes(), 0usize);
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
                    i = (i + 1).min(bytes.len());
                }
                b']' => {
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                _ => i += 1,
            }
            continue;
        }
        let ch = raw[i..].chars().next().unwrap();
        no_ansi.push(ch);
        i += ch.len_utf8();
    }
    no_ansi
        .replace("\r\n", "\n")
        .lines()
        .filter_map(|line| {
            let seg = if line.contains('\r') {
                line.rsplit('\r')
                    .find(|s| !s.trim().is_empty())
                    .unwrap_or("")
            } else {
                line
            };
            let t = seg.trim();
            (!t.is_empty()).then(|| t.to_string())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn parse_agy_models_output(raw: &str) -> Vec<DiscoveredAgyModel> {
    let (mut out, mut seen) = (Vec::new(), HashSet::new());
    let push =
        |id: &str, label: &str, out: &mut Vec<DiscoveredAgyModel>, seen: &mut HashSet<String>| {
            let (ci, cl) = (id.trim(), label.trim());
            if !ci.is_empty() && !cl.is_empty() && seen.insert(ci.to_string()) {
                out.push(DiscoveredAgyModel {
                    id: ci.to_string(),
                    label: cl.to_string(),
                });
            }
        };
    let parse_tsv = |text: &str, out: &mut Vec<DiscoveredAgyModel>, seen: &mut HashSet<String>| {
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((id, label)) = line.split_once('\t')
                && !id.trim().is_empty()
                && !id.trim().chars().any(char::is_whitespace)
                && !label.trim().is_empty()
            {
                push(id, label, out, seen);
            } else if let Some((id, label)) = trimmed.split_once("  ")
                && !id.trim().is_empty()
                && !id.trim().chars().any(char::is_whitespace)
                && !label.trim().is_empty()
                && id.contains('-')
            {
                push(id, label, out, seen);
            }
        }
    };

    for seg in raw
        .replace("\r\n", "\n")
        .lines()
        .flat_map(|l| l.split('\r'))
    {
        let t = seg.trim();
        if !t.starts_with('{') {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(t) {
            if let Some(arr) = val
                .pointer("/command/data/models")
                .and_then(|v| v.as_array())
                .or_else(|| val.get("models").and_then(|v| v.as_array()))
            {
                for item in arr {
                    push(
                        item.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                        item.get("label").and_then(|v| v.as_str()).unwrap_or(""),
                        &mut out,
                        &mut seen,
                    );
                }
            }
            if out.is_empty()
                && let Some(resp) = val.get("response").and_then(|v| v.as_str())
            {
                parse_tsv(resp, &mut out, &mut seen);
            }
        }
    }
    if out.is_empty() {
        parse_tsv(&clean_cli_terminal_output(raw), &mut out, &mut seen);
    }
    out
}

#[rustfmt::skip]
const STATIC_SLUGS: &[(&str, &str)] = &[
    ("Gemini Neon (Low)", "gemini-4-neon-low"), ("Gemini Neon (Medium)", "gemini-4-neon-medium"),
    ("Gemini Neon (High)", "gemini-4-neon-high"), ("Gemini Neon (XHigh)", "gemini-4-neon-xhigh"),
    ("Gemini Carbon (Low)", "gemini-4-carbon-low"), ("Gemini Carbon (Medium)", "gemini-4-carbon-medium"),
    ("Gemini Carbon (High)", "gemini-4-carbon-high"),
    ("Gemini Helium (Low)", "gemini-helium-low"), ("Gemini Helium (Medium)", "gemini-helium-medium"),
    ("Gemini Helium (High)", "gemini-helium-high"), ("Gemini Helium (XHigh)", "gemini-helium-xhigh"),
    ("Gemini Hydrogen (Low)", "gemini-4-hydrogen-low"), ("Gemini Hydrogen (Medium)", "gemini-4-hydrogen-medium"),
    ("Gemini Hydrogen (High)", "gemini-4-hydrogen-high"), ("Gemini Hydrogen (XHigh)", "gemini-4-hydrogen-xhigh"),
    ("Gemini Argon (Low)", "gemini-4-argon-low"), ("Gemini Argon (Medium)", "gemini-4-argon-medium"),
    ("Gemini Argon (High)", "gemini-4-argon-high"),
    ("Gemini 3.8 Flash (Low)", "gemini-3.8-flash-low"), ("Gemini 3.8 Flash (Medium)", "gemini-3.8-flash-medium"),
    ("Gemini 3.8 Flash (High)", "gemini-3.8-flash-high"), ("Claude Opus 5.5 (Low)", "claude-opus-5-5-low"),
    ("Claude Opus 5.5 (Medium)", "claude-opus-5-5-medium"), ("Claude Opus 5.5 (High)", "claude-opus-5-5-high"),
    ("Claude Sonnet 5.5 (Low)", "claude-sonnet-5-5-low"), ("Claude Sonnet 5.5 (Medium)", "claude-sonnet-5-5-medium"),
    ("Claude Sonnet 5.5 (High)", "claude-sonnet-5-5-high"), ("Orchestrator (Neon)", "gemini-pro-orchestrator-neon"),
    ("Orchestrator (Carbon)", "gemini-pro-orchestrator"), ("Orchestrator (Opus 5.5)", "gemini-pro-orchestrator"),
    ("Orchestrator (Claude Opus 5.5)", "gemini-pro-orchestrator"), ("Orchestrator (Argon)", "gemini-pro-orchestrator-argon"),
    ("GPT-OSS 120B (Medium)", "gpt-oss-120b-medium"),
];

pub fn model_display_to_agy_slug_with_discovered(
    discovered: &[DiscoveredAgyModel],
    display_name: &str,
) -> Option<String> {
    let t = display_name.trim();
    if t.is_empty() {
        return None;
    }
    let canon = canonicalize_model_display(t);
    if let Some(found) = discovered.iter().find(|m| {
        m.label.eq_ignore_ascii_case(t)
            || m.id.eq_ignore_ascii_case(t)
            || canonicalize_model_display(&m.label).eq_ignore_ascii_case(&canon)
    }) {
        return Some(found.id.clone());
    }
    STATIC_SLUGS
        .iter()
        .find_map(|(k, v)| {
            (k.eq_ignore_ascii_case(&canon) || k.eq_ignore_ascii_case(t)).then(|| (*v).to_string())
        })
        .or_else(|| (!t.contains(' ')).then(|| t.to_string()))
}

/// Resolves a user-entered model query (exact label, agy slug, family prefix, or fuzzy tokens)
/// against the live catalog + discovered list into a canonical display name.
pub fn resolve_model_query_with_discovered(
    query: &str,
    catalog: &[ModelFamilySpec],
    discovered: &[DiscoveredAgyModel],
) -> Option<String> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    let canon_q = canonicalize_model_display(q);
    let ql = canon_q.to_ascii_lowercase();
    if let Some(m) = discovered.iter().find(|m| {
        m.label.eq_ignore_ascii_case(q)
            || m.id.eq_ignore_ascii_case(q)
            || canonicalize_model_display(&m.label).eq_ignore_ascii_case(&canon_q)
    }) {
        return Some(canonicalize_model_display(&m.label));
    }
    if let Some((label, _)) = STATIC_SLUGS
        .iter()
        .find(|(label, slug)| label.eq_ignore_ascii_case(&canon_q) || slug.eq_ignore_ascii_case(q))
    {
        return Some(canonicalize_model_display(label));
    }
    let q = canon_q.as_str();
    for spec in catalog {
        if spec.family.eq_ignore_ascii_case(q) {
            return Some(spec.compose_name(spec.default_tier_idx));
        }
        for ti in 0..spec.tiers.len() {
            let full = spec.compose_name(ti);
            if full.eq_ignore_ascii_case(q) {
                return Some(full);
            }
        }
    }
    let tokens: Vec<&str> = ql.split_whitespace().collect();
    if !tokens.is_empty() {
        for spec in catalog {
            for ti in 0..spec.tiers.len().max(1) {
                let full = spec.compose_name(ti);
                let fl = full.to_ascii_lowercase();
                let slug = model_display_to_agy_slug_with_discovered(discovered, &full)
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if tokens
                    .iter()
                    .all(|tok| fl.contains(tok) || slug.contains(tok))
                {
                    if tokens.len() == 1 && spec.family.to_ascii_lowercase().contains(tokens[0]) {
                        return Some(spec.compose_name(spec.default_tier_idx));
                    }
                    return Some(full);
                }
            }
        }
    }
    None
}

pub fn resolve_model_query(query: &str, catalog: &[ModelFamilySpec]) -> Option<String> {
    resolve_model_query_with_discovered(query, catalog, &current_discovered_models())
}

pub fn model_display_to_agy_slug(display_name: &str) -> Option<String> {
    model_display_to_agy_slug_with_discovered(&current_discovered_models(), display_name)
}

pub fn split_model_and_tier(full_name: &str) -> (&str, Option<&str>) {
    let t = full_name.trim();
    if let Some(i) = t.rfind(" (")
        && let Some(inner) = t[i + 2..].strip_suffix(')')
        && !t[..i].trim().is_empty()
        && !inner.trim().is_empty()
    {
        return (t[..i].trim(), Some(inner.trim()));
    }
    (t, None)
}

pub fn canonicalize_model_family(fam: &str) -> &str {
    let t = fam.trim();
    for (legacy, canon) in [
        ("Gemini 4 Neon", "Gemini Neon"),
        ("Gemini 4 Carbon", "Gemini Carbon"),
        ("Gemini 4 Helium", "Gemini Helium"),
        ("Gemini 4 Hydrogen", "Gemini Hydrogen"),
        ("Gemini 4 Argon", "Gemini Argon"),
    ] {
        if t.eq_ignore_ascii_case(legacy) || t.eq_ignore_ascii_case(canon) {
            return canon;
        }
    }
    t
}

pub fn model_families_match(a: &str, b: &str) -> bool {
    canonicalize_model_family(a).eq_ignore_ascii_case(canonicalize_model_family(b))
}

pub fn canonicalize_model_display(name: &str) -> String {
    let t = name.trim();
    if t.is_empty() {
        return String::new();
    }
    let (fam, tier) = split_model_and_tier(t);
    let cf = canonicalize_model_family(fam);
    if cf == fam {
        return t.to_string();
    }
    match tier {
        Some(tr) => format!("{cf} ({tr})"),
        None => cf.to_string(),
    }
}

pub(crate) fn standard_effort_rank(tier: &str) -> Option<u8> {
    match tier.to_ascii_lowercase().as_str() {
        "none" => Some(0),
        "low" => Some(1),
        "medium" => Some(2),
        "high" => Some(3),
        "xhigh" => Some(4),
        "max" => Some(5),
        _ => None,
    }
}

pub(crate) fn static_baseline_model_catalog() -> Vec<ModelFamilySpec> {
    #[rustfmt::skip]
    const SPECS: &[(&str, &[&str], usize)] = &[
        ("Gemini Neon", &["Low", "Medium", "High", "XHigh"], 2),
        ("Gemini Carbon", &["Low", "Medium", "High"], 1),
        ("Gemini Helium", &["Low", "Medium", "High", "XHigh"], 2),
        ("Gemini Hydrogen", &["Low", "Medium", "High", "XHigh"], 2),
        ("Orchestrator", &["Neon", "Carbon", "Opus 5.5"], 0),
        ("Claude Opus 5.5", &["Low", "Medium", "High"], 2),
        ("Claude Sonnet 5.5", &["Low", "Medium", "High"], 2),
        ("Gemini Argon", &["Low", "Medium", "High"], 1),
        ("Gemini 3.8 Flash", &["Low", "Medium", "High"], 2),
        ("GPT-OSS 120B", &["Medium"], 0),
    ];
    SPECS
        .iter()
        .map(|&(fam, tiers, default_tier_idx)| ModelFamilySpec {
            family: fam.into(),
            tiers: tiers.iter().map(|t| (*t).into()).collect(),
            default_tier_idx,
            has_multi_tiers: tiers.len() > 1,
        })
        .collect()
}

pub fn build_model_catalog_with_discovered(
    discovered: &[DiscoveredAgyModel],
    current: &str,
    default_model: &str,
) -> Vec<ModelFamilySpec> {
    let mut catalog = if discovered.is_empty() {
        static_baseline_model_catalog()
    } else {
        let mut accums: Vec<(String, Vec<String>, Option<String>)> = Vec::new();
        for item in discovered {
            let (raw_fam, tier_opt) = split_model_and_tier(item.label.trim());
            let fam = canonicalize_model_family(raw_fam);
            if fam.is_empty() {
                continue;
            }
            if let Some((_, tiers, _)) = accums
                .iter_mut()
                .find(|(f, _, _)| model_families_match(f, fam))
            {
                if let Some(t) = tier_opt
                    && !tiers.iter().any(|x| x.eq_ignore_ascii_case(t))
                {
                    tiers.push(t.to_string());
                }
            } else {
                accums.push((
                    fam.to_string(),
                    tier_opt.map(|t| vec![t.to_string()]).unwrap_or_default(),
                    tier_opt.map(str::to_owned),
                ));
            }
        }
        if accums.is_empty() {
            static_baseline_model_catalog()
        } else {
            accums
                .into_iter()
                .map(|(family, mut tiers, first_tier)| {
                    if family.eq_ignore_ascii_case("Orchestrator") {
                        // Align with agy 1.5.27+ Orchestrator planner variants: Neon / Carbon / Opus 5.5
                        // (retiring legacy Argon when `agy models` still lists the older slug).
                        tiers.retain(|t| !t.eq_ignore_ascii_case("Argon"));
                        for expected in ["Neon", "Carbon", "Opus 5.5"] {
                            if !tiers.iter().any(|t| t.eq_ignore_ascii_case(expected)) {
                                tiers.push(expected.to_string());
                            }
                        }
                    } else if tiers.len() > 1
                        && tiers.iter().all(|t| standard_effort_rank(t).is_some())
                    {
                        tiers.sort_by_key(|t| standard_effort_rank(t).unwrap_or(99));
                    }
                    let default_tier_idx = if first_tier
                        .as_deref()
                        .is_some_and(|t| t.eq_ignore_ascii_case("Low"))
                        && let Some(hi) = tiers.iter().position(|t| t.eq_ignore_ascii_case("High"))
                    {
                        hi
                    } else {
                        first_tier
                            .as_ref()
                            .and_then(|f| tiers.iter().position(|t| t == f))
                            .unwrap_or(0)
                    };
                    let has_multi_tiers = tiers.len() > 1;
                    ModelFamilySpec {
                        family,
                        tiers,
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
        let (raw_fam, tier_opt) = split_model_and_tier(extra);
        let fam = canonicalize_model_family(raw_fam);
        if let Some(ex) = catalog
            .iter_mut()
            .find(|c| model_families_match(&c.family, fam))
        {
            if let Some(t) = tier_opt
                && !ex.tiers.iter().any(|x| x.eq_ignore_ascii_case(t))
            {
                ex.tiers.push(t.to_string());
                ex.has_multi_tiers = ex.tiers.len() > 1;
            }
        } else {
            catalog.insert(
                0,
                ModelFamilySpec {
                    family: fam.to_string(),
                    tiers: tier_opt.map(|t| vec![t.to_string()]).unwrap_or_default(),
                    default_tier_idx: 0,
                    has_multi_tiers: false,
                },
            );
        }
    }
    catalog
}

pub fn build_model_catalog(current: &str, default_model: &str) -> Vec<ModelFamilySpec> {
    build_model_catalog_with_discovered(&current_discovered_models(), current, default_model)
}

pub fn init_picker_selection(
    catalog: &[ModelFamilySpec],
    active_model: &str,
) -> (usize, Vec<usize>) {
    let mut tier_indices: Vec<usize> = catalog.iter().map(|c| c.default_tier_idx).collect();
    let (fam, tier_opt) = split_model_and_tier(active_model);
    let mut active_fam = 0;
    if let Some(fi) = catalog
        .iter()
        .position(|c| model_families_match(&c.family, fam))
    {
        active_fam = fi;
        if let Some(t) = tier_opt
            && let Some(ti) = catalog[fi]
                .tiers
                .iter()
                .position(|x| x.eq_ignore_ascii_case(t))
        {
            tier_indices[fi] = ti;
        }
    }
    (active_fam, tier_indices)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchestratorConfig {
    pub planner: String,
    pub executor: String,
}

pub const ORCHESTRATOR_PLANNER_FAMILIES: &[&str] =
    &["Gemini Neon", "Gemini Carbon", "Claude Opus 5.5"];

pub const ORCHESTRATOR_EXECUTOR_FAMILIES: &[&str] = &[
    "Gemini Helium",
    "Gemini Hydrogen",
    "Gemini Neon",
    "Claude Sonnet 5.5",
];

impl Default for OrchestratorConfig {
    fn default() -> Self {
        Self {
            planner: "Gemini Neon (High)".into(),
            executor: "Gemini Hydrogen (High)".into(),
        }
    }
}

impl OrchestratorConfig {
    pub fn to_settings_override_json(&self) -> String {
        serde_json::json!({ "orchestrator": { "planner": self.planner, "executor": self.executor } }).to_string()
    }
}

pub fn is_orchestrator_model(model_name: &str) -> bool {
    split_model_and_tier(model_name)
        .0
        .eq_ignore_ascii_case("Orchestrator")
        || model_name.to_ascii_lowercase().contains("orchestrator")
}

pub fn orchestrator_variant_to_planner_family(variant: &str) -> &'static str {
    let lc = variant.trim().to_ascii_lowercase();
    if lc.contains("neon") {
        "Gemini Neon"
    } else if lc.contains("opus") {
        "Claude Opus 5.5"
    } else if lc.contains("argon") {
        "Gemini Argon"
    } else if lc.contains("helium") {
        "Gemini Helium"
    } else if lc.contains("hydrogen") {
        "Gemini Hydrogen"
    } else {
        "Gemini Carbon"
    }
}

pub fn planner_family_to_orchestrator_variant(family: &str) -> Option<&'static str> {
    let lc = family.trim().to_ascii_lowercase();
    [
        ("neon", "Neon"),
        ("carbon", "Carbon"),
        ("opus", "Opus 5.5"),
        ("argon", "Argon"),
    ]
    .into_iter()
    .find_map(|(k, v)| lc.contains(k).then_some(v))
}

pub fn normalize_model_stat_name(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return "未知模型".into();
    }
    if let Some(found) = current_discovered_models()
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(t) || m.label.eq_ignore_ascii_case(t))
    {
        let fam = canonicalize_model_family(split_model_and_tier(&found.label).0);
        if !fam.is_empty() {
            return fam.to_string();
        }
    }
    let lc = t.to_ascii_lowercase();
    #[rustfmt::skip]
    const RULES: &[(&[&str], &str)] = &[
        (&["orchestrator"], "Orchestrator"), (&["helium"], "Gemini Helium"), (&["hydrogen"], "Gemini Hydrogen"),
        (&["neon"], "Gemini Neon"), (&["carbon"], "Gemini Carbon"), (&["argon"], "Gemini Argon"), (&["3.8-flash", "3.8 flash"], "Gemini 3.8 Flash"),
        (&["flash"], "Gemini Flash"), (&["opus"], "Claude Opus 5.5"), (&["sonnet"], "Claude Sonnet 5.5"),
        (&["haiku"], "Claude Haiku"), (&["gpt-oss", "120b"], "GPT-OSS 120B"),
    ];
    RULES
        .iter()
        .find_map(|(pats, name)| {
            pats.iter()
                .any(|p| lc.contains(p))
                .then(|| (*name).to_string())
        })
        .unwrap_or_else(|| canonicalize_model_family(split_model_and_tier(t).0).to_string())
}
