use ratatui::style::{Color, Modifier, Style};

pub const FONT_SIZE_OPTIONS: &[u16] = &[9, 10, 11, 12, 13, 14];
pub const SYSTEM_FONT_FAMILY: &str = "system";
pub const LXGW_FONT_FAMILY: &str = "LXGW WenKai Mono";
pub const LXGW_FONT_LABEL: &str = "霞鹜文楷等宽";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontOption {
    pub family: &'static str,
    pub label: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedFontOption {
    pub family: String,
    pub label: String,
}

pub const FONT_OPTIONS: &[FontOption] = &[
    FontOption {
        family: SYSTEM_FONT_FAMILY,
        label: "系统默认",
    },
    FontOption {
        family: LXGW_FONT_FAMILY,
        label: LXGW_FONT_LABEL,
    },
];

pub fn is_system_font_family(family: &str) -> bool {
    let t = family.trim();
    t.is_empty()
        || t.eq_ignore_ascii_case(SYSTEM_FONT_FAMILY)
        || t.eq_ignore_ascii_case("monospace")
}

pub fn normalize_font_family(family: &str) -> String {
    if is_system_font_family(family) {
        SYSTEM_FONT_FAMILY.to_string()
    } else {
        family.trim().to_string()
    }
}

pub fn build_dynamic_font_options(
    system_mono_family: &str,
    has_lxgw: bool,
) -> Vec<ResolvedFontOption> {
    let sys_clean = system_mono_family.trim();
    let sys_is_known = !sys_clean.is_empty()
        && !sys_clean.eq_ignore_ascii_case(SYSTEM_FONT_FAMILY)
        && !sys_clean.eq_ignore_ascii_case("monospace");
    let sys_opt = FONT_OPTIONS[0];
    let lxgw_opt = FONT_OPTIONS[1];
    let sys_label = if sys_is_known {
        format!("{}（{sys_clean}）", sys_opt.label)
    } else {
        sys_opt.label.to_string()
    };
    let mut opts = vec![ResolvedFontOption {
        family: sys_opt.family.to_string(),
        label: sys_label,
    }];
    if has_lxgw && !sys_clean.eq_ignore_ascii_case(lxgw_opt.family) {
        opts.push(ResolvedFontOption {
            family: lxgw_opt.family.to_string(),
            label: lxgw_opt.label.to_string(),
        });
    }
    opts
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::enum_variant_names)]
pub enum ThemePreset {
    #[default]
    ClaudeDark,
    ClaudeParchment,
    ClaudeEspresso,
    ClaudeSand,
    ClaudeMidnight,
    ClaudePitch,
    ClaudePaper,
    AgedParchment,
}

const fn rgb(t: (u8, u8, u8)) -> Color {
    Color::Rgb(t.0, t.1, t.2)
}

#[rustfmt::skip]
const fn pal(c: [(u8, u8, u8); 16], scrim_rgb: (u8, u8, u8), scrim_fg_rgb: (u8, u8, u8), is_light: bool) -> Theme {
    Theme {
        bg_base: rgb(c[0]), bg_panel: rgb(c[0]), bg_surface: rgb(c[1]), bg_highlight: rgb(c[2]),
        fg_primary: rgb(c[3]), fg_bold: rgb(c[4]), fg_secondary: rgb(c[5]), fg_muted: rgb(c[6]),
        accent_brand: rgb(c[7]), accent_soft: rgb(c[8]), accent_green: rgb(c[9]), accent_amber: rgb(c[10]),
        accent_red: rgb(c[11]), border_dim: rgb(c[12]), border_accent: rgb(c[13]),
        selection_bg: rgb(c[14]), selection_fg: rgb(c[15]), scrim_rgb, scrim_fg_rgb, is_light,
    }
}

#[rustfmt::skip]
const PRESET_META: &[(ThemePreset, &str, &str)] = &[
    (ThemePreset::ClaudeDark, "claude-dark", "经典暗曜"),
    (ThemePreset::ClaudeParchment, "claude-parchment", "德化白瓷"),
    (ThemePreset::ClaudeEspresso, "claude-espresso", "暖棕深咖"),
    (ThemePreset::ClaudeSand, "claude-sand", "杏粉莓红"),
    (ThemePreset::ClaudeMidnight, "claude-midnight", "汝窑天青"),
    (ThemePreset::ClaudePitch, "claude-pitch", "纯黑极夜"),
    (ThemePreset::ClaudePaper, "claude-paper", "护眼宣纸"),
    (ThemePreset::AgedParchment, "aged-parchment", "做旧宣纸"),
];

impl ThemePreset {
    #[rustfmt::skip]
    pub const ALL: &'static [ThemePreset] = &[
        Self::ClaudeDark, Self::ClaudeParchment, Self::ClaudeEspresso, Self::ClaudeSand,
        Self::ClaudeMidnight, Self::ClaudePitch, Self::ClaudePaper, Self::AgedParchment,
    ];

    pub fn from_id(id: &str) -> Self {
        let norm = id.trim().replace('_', "-");
        PRESET_META
            .iter()
            .find_map(|&(p, k, _)| (k == norm).then_some(p))
            .unwrap_or(Self::ClaudeDark)
    }
    pub fn id(self) -> &'static str {
        PRESET_META[self.index()].1
    }
    pub fn name(self) -> &'static str {
        PRESET_META[self.index()].2
    }
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&p| p == self).unwrap_or(0)
    }
    pub fn from_index(idx: usize) -> Self {
        Self::ALL.get(idx).copied().unwrap_or_default()
    }

    #[rustfmt::skip]
    pub fn theme(self) -> Theme {
        use crate::ui::aged_paper::{CINNABAR_BORDER_RGB, INK_PRIMARY_RGB, PAPER_BASE_RGB, PAPER_OXIDIZED_RGB};
        match self {
            Self::ClaudeDark => pal([
                (24,23,22), (42,40,38), (58,53,49), (240,235,225), (255,246,232), (210,202,190), (140,130,120), (217,119,87),
                (224,139,112), (120,175,110), (230,180,80), (211,77,55), (85,78,72), (217,119,87), (96,68,50), (250,247,242),
            ], (10,10,12), (42,40,38), false),
            Self::ClaudeParchment => pal([
                (243,231,204), (231,216,184), (226,206,166), (36,36,38), (35,54,82), (99,67,50), (116,100,125), (185,65,53),
                (53,108,158), (43,128,89), (164,111,81), (185,65,53), (198,182,152), (185,65,53), (167,186,223), (36,36,38),
            ], (206,193,166), (146,134,114), true),
            Self::ClaudeEspresso => pal([
                (33,28,25), (48,40,36), (70,57,50), (245,237,227), (255,248,240), (216,201,184), (156,139,122), (224,122,95),
                (234,150,126), (129,178,154), (234,182,91), (217,83,79), (99,83,73), (224,122,95), (108,72,54), (252,247,240),
            ], (14,11,10), (52,44,40), false),
            Self::ClaudeSand => pal([
                (231,206,195), (221,191,179), (215,181,168), (43,18,22), (26,8,12), (76,46,52), (105,76,82), (198,62,12),
                (30,112,148), (38,112,68), (96,80,142), (182,26,42), (188,165,155), (216,74,18), (197,218,230), (43,18,22),
            ], (196,173,163), (136,118,112), true),
            Self::ClaudeMidnight => pal([
                (195,216,220), (179,204,210), (168,196,204), (24,38,56), (16,24,36), (45,68,90), (71,94,108), (28,90,142),
                (76,58,134), (26,110,74), (126,74,44), (172,48,38), (150,176,182), (42,104,156), (232,220,180), (24,38,56),
            ], (162,182,188), (104,122,128), true),
            Self::ClaudePitch => pal([
                (14,14,13), (28,27,25), (46,43,40), (247,243,235), (255,255,255), (217,210,197), (138,129,119), (226,125,92),
                (235,150,122), (130,192,118), (240,190,89), (224,82,60), (74,68,63), (226,125,92), (98,66,48), (255,252,246),
            ], (4,4,4), (36,34,32), false),
            Self::ClaudePaper => pal([
                (222,214,193), (210,200,177), (201,189,163), (36,32,26), (22,18,14), (78,67,54), (98,88,74), (158,56,30),
                (42,92,134), (34,100,58), (128,78,22), (170,40,42), (176,166,143), (158,56,30), (191,209,214), (28,25,21),
            ], (186,177,158), (124,116,100), true),
            Self::AgedParchment => pal([
                PAPER_BASE_RGB, (206,187,152), (198,176,138), INK_PRIMARY_RGB, (28,22,18), (86,68,52), (112,94,74), CINNABAR_BORDER_RGB,
                (46,88,118), (54,104,68), (138,82,32), CINNABAR_BORDER_RGB, (138,116,90), CINNABAR_BORDER_RGB, (186,198,196), (32,27,22),
            ], PAPER_OXIDIZED_RGB, (118,100,78), true),
        }
    }
}

#[rustfmt::skip]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub bg_base: Color, pub bg_panel: Color, pub bg_surface: Color, pub bg_highlight: Color,
    pub fg_primary: Color, pub fg_bold: Color, pub fg_secondary: Color, pub fg_muted: Color,
    pub accent_brand: Color, pub accent_soft: Color, pub accent_green: Color, pub accent_amber: Color,
    pub accent_red: Color, pub border_dim: Color, pub border_accent: Color,
    pub selection_bg: Color, pub selection_fg: Color,
    pub scrim_rgb: (u8, u8, u8), pub scrim_fg_rgb: (u8, u8, u8), pub is_light: bool,
}

impl Default for Theme {
    fn default() -> Self {
        ThemePreset::ClaudeDark.theme()
    }
}

impl Theme {
    pub fn title_style(&self) -> Style {
        Style::default()
            .fg(self.fg_secondary)
            .add_modifier(Modifier::BOLD)
    }
    pub fn border_style(&self) -> Style {
        Style::default().fg(self.border_dim)
    }
    pub fn input_border_style(&self) -> Style {
        Style::default().fg(self.border_accent)
    }
    pub fn bg_hex(&self) -> String {
        color_to_hex(self.bg_base, "#181716")
    }
    pub fn fg_hex(&self) -> String {
        color_to_hex(self.fg_primary, "#F0EBE1")
    }
}

fn color_to_hex(color: Color, fallback: &str) -> String {
    match color {
        Color::Rgb(r, g, b) => format!("#{r:02X}{g:02X}{b:02X}"),
        _ => fallback.to_string(),
    }
}
