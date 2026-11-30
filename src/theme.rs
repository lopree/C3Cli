use ratatui::style::{Color, Modifier, Style};

/// Supported font size presets (in pt) selectable in the Settings panel.
pub const FONT_SIZE_OPTIONS: &[u16] = &[9, 10, 11, 12, 13, 14];

/// Curated default monospace & CJK font (`LXGW WenKai Mono` only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontOption {
    pub family: &'static str,
    pub label: &'static str,
}

pub const FONT_OPTIONS: &[FontOption] = &[FontOption {
    family: "LXGW WenKai Mono",
    label: "霞鹜文楷等宽",
}];

/// Coordinated Claude Code color palette preset (updates base canvas + all semantic colors).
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

impl ThemePreset {
    pub const ALL: &'static [ThemePreset] = &[
        Self::ClaudeDark,
        Self::ClaudeParchment,
        Self::ClaudeEspresso,
        Self::ClaudeSand,
        Self::ClaudeMidnight,
        Self::ClaudePitch,
        Self::ClaudePaper,
        Self::AgedParchment,
    ];

    pub fn from_id(id: &str) -> Self {
        match id.trim() {
            "claude-parchment" => Self::ClaudeParchment,
            "claude-espresso" => Self::ClaudeEspresso,
            "claude-sand" => Self::ClaudeSand,
            "claude-midnight" => Self::ClaudeMidnight,
            "claude-pitch" => Self::ClaudePitch,
            "claude-paper" => Self::ClaudePaper,
            "aged-parchment" | "aged_parchment" => Self::AgedParchment,
            _ => Self::ClaudeDark,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::ClaudeDark => "claude-dark",
            Self::ClaudeParchment => "claude-parchment",
            Self::ClaudeEspresso => "claude-espresso",
            Self::ClaudeSand => "claude-sand",
            Self::ClaudeMidnight => "claude-midnight",
            Self::ClaudePitch => "claude-pitch",
            Self::ClaudePaper => "claude-paper",
            Self::AgedParchment => "aged-parchment",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ClaudeDark => "Claude 经典暗曜",
            Self::ClaudeParchment => "传统色 · 德化白瓷",
            Self::ClaudeEspresso => "Claude 暖棕深咖",
            Self::ClaudeSand => "传统色 · 杏粉莓红",
            Self::ClaudeMidnight => "传统色 · 汝窑天青",
            Self::ClaudePitch => "Claude 纯黑极夜",
            Self::ClaudePaper => "传统色 · 护眼宣纸",
            Self::AgedParchment => "古籍 · 做旧宣纸",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&p| p == self).unwrap_or(0)
    }

    pub fn from_index(idx: usize) -> Self {
        Self::ALL.get(idx).copied().unwrap_or_default()
    }

    pub fn theme(self) -> Theme {
        match self {
            Self::ClaudeDark => Theme {
                bg_base: Color::Rgb(24, 23, 22),        // #181716
                bg_panel: Color::Rgb(24, 23, 22),       // #181716
                bg_surface: Color::Rgb(42, 40, 38),     // #2A2826
                bg_highlight: Color::Rgb(58, 53, 49),   // #3A3531
                fg_primary: Color::Rgb(240, 235, 225),  // #F0EBE1
                fg_bold: Color::Rgb(255, 246, 232),     // #FFF6E8
                fg_secondary: Color::Rgb(210, 202, 190), // #D2CABE
                fg_muted: Color::Rgb(140, 130, 120),    // #8C8278
                accent_brand: Color::Rgb(217, 119, 87), // #D97757
                accent_soft: Color::Rgb(224, 139, 112), // #E08B70
                accent_green: Color::Rgb(120, 175, 110), // #78AF6E
                accent_amber: Color::Rgb(230, 180, 80), // #E6B450
                accent_red: Color::Rgb(211, 77, 55),    // #D34D37
                border_dim: Color::Rgb(85, 78, 72),     // #554E48
                border_accent: Color::Rgb(217, 119, 87), // #D97757
                selection_bg: Color::Rgb(96, 68, 50),
                selection_fg: Color::Rgb(250, 247, 242),
                scrim_rgb: (10, 10, 12),
                scrim_fg_rgb: (42, 40, 38),
                is_light: false,
            },
            Self::ClaudeParchment => Theme {
                bg_base: Color::Rgb(243, 231, 204),      // #F3E7CC 19｜德化白（温润白瓷护眼底色）
                bg_panel: Color::Rgb(243, 231, 204),     // #F3E7CC 19｜德化白
                bg_surface: Color::Rgb(231, 216, 184),   // #E7D8B8 暖瓷暗釉底托
                bg_highlight: Color::Rgb(226, 206, 166), // #E2CEA6 柔润茶黄选中行
                fg_primary: Color::Rgb(36, 36, 38),      // #242426 20｜墨色（浓淡墨痕）
                fg_bold: Color::Rgb(35, 54, 82),         // #233652 15｜靛青（加粗强调）
                fg_secondary: Color::Rgb(99, 67, 50),    // #634332 18｜栗色（栏目标题与次级正文）
                fg_muted: Color::Rgb(116, 100, 125),     // #74647D 01｜暮山紫（时间戳与远山薄雾弱提示）
                accent_brand: Color::Rgb(185, 65, 53),   // #B94135 02｜朱砂（主视觉印章红）
                accent_soft: Color::Rgb(53, 108, 158),   // #356C9E 04｜石青（二级标题与交互徽章）
                accent_green: Color::Rgb(43, 128, 89),   // #2B8059 12｜石绿（健康配额与完成态）
                accent_amber: Color::Rgb(164, 111, 81),  // #A46F51 17｜赭石（行内代码与温润提醒）
                accent_red: Color::Rgb(185, 65, 53),     // #B94135 02｜朱砂（告警与高负载）
                border_dim: Color::Rgb(198, 182, 152),   // #C6B698 温润素坯细框线
                border_accent: Color::Rgb(185, 65, 53),  // #B94135 02｜朱砂（聚焦输入框线）
                selection_bg: Color::Rgb(167, 186, 223), // #A7BADF 14｜缥（轻薄蓝绢选区底色）
                selection_fg: Color::Rgb(36, 36, 38),    // #242426 20｜墨色
                scrim_rgb: (206, 193, 166),
                scrim_fg_rgb: (146, 134, 114),
                is_light: true,
            },
            Self::ClaudeEspresso => Theme {
                bg_base: Color::Rgb(33, 28, 25),        // #211C19
                bg_panel: Color::Rgb(33, 28, 25),       // #211C19
                bg_surface: Color::Rgb(48, 40, 36),     // #302824
                bg_highlight: Color::Rgb(70, 57, 50),   // #463932
                fg_primary: Color::Rgb(245, 237, 227),  // #F5EDE3
                fg_bold: Color::Rgb(255, 248, 240),     // #FFF8F0
                fg_secondary: Color::Rgb(216, 201, 184), // #D8C9B8
                fg_muted: Color::Rgb(156, 139, 122),    // #9C8B7A
                accent_brand: Color::Rgb(224, 122, 95), // #E07A5F
                accent_soft: Color::Rgb(234, 150, 126), // #EA967E
                accent_green: Color::Rgb(129, 178, 154), // #81B29A
                accent_amber: Color::Rgb(234, 182, 91), // #EAB65B
                accent_red: Color::Rgb(217, 83, 79),    // #D9534F
                border_dim: Color::Rgb(99, 83, 73),     // #635349
                border_accent: Color::Rgb(224, 122, 95), // #E07A5F
                selection_bg: Color::Rgb(108, 72, 54),
                selection_fg: Color::Rgb(252, 247, 240),
                scrim_rgb: (14, 11, 10),
                scrim_fg_rgb: (52, 44, 40),
                is_light: false,
            },
            Self::ClaudeSand => Theme {
                bg_base: Color::Rgb(231, 206, 195),      // #E7CEC3 沉稳杏粉底（有色温润亮色、彻底去白光感）
                bg_panel: Color::Rgb(231, 206, 195),     // #E7CEC3 沉稳杏粉底
                bg_surface: Color::Rgb(221, 191, 179),   // #DDBFB3 深一阶杏陶浮层
                bg_highlight: Color::Rgb(215, 181, 168), // #D7B5A8 柔和藕杏选中行
                fg_primary: Color::Rgb(43, 18, 22),      // #2B1216 李紫（11.7:1 浓墨正文）
                fg_bold: Color::Rgb(26, 8, 12),          // #1A080C 深李紫浓墨（加粗强调）
                fg_secondary: Color::Rgb(76, 46, 52),    // #4C2E34 紫檀深灰（栏目标题与状态栏）
                fg_muted: Color::Rgb(105, 76, 82),       // #694C52 鼠背灰深阶（5.1:1 清晰弱提示）
                accent_brand: Color::Rgb(198, 62, 12),   // #C63E0C 莓酱红深阶（高对比文字与光标）
                accent_soft: Color::Rgb(30, 112, 148),   // #1E7094 云山蓝深阶（二级标题与复制胶囊）
                accent_green: Color::Rgb(38, 112, 68),   // #267044 松霜绿深阶（健康配额与完成态）
                accent_amber: Color::Rgb(96, 80, 142),   // #60508E 藤萝紫深阶（行内代码与三级标题）
                accent_red: Color::Rgb(182, 26, 42),     // #B61A2A 枫叶红深阶（告警与高负载）
                border_dim: Color::Rgb(188, 165, 155),   // #BCA59B 暖玛瑙灰细框线
                border_accent: Color::Rgb(216, 74, 18),  // #D84A12 莓酱红聚焦输入框线
                selection_bg: Color::Rgb(197, 218, 230), // #C5DAE6 浅云山蓝选区（与杏粉底冷暖区分清晰）
                selection_fg: Color::Rgb(43, 18, 22),    // #2B1216 李紫
                scrim_rgb: (196, 173, 163),
                scrim_fg_rgb: (136, 118, 112),
                is_light: true,
            },
            Self::ClaudeMidnight => Theme {
                bg_base: Color::Rgb(195, 216, 220),      // #C3D8DC 汝窑天青浅釉（月白与天青调和，同亮度 0.659）
                bg_panel: Color::Rgb(195, 216, 220),     // #C3D8DC 汝窑天青浅釉
                bg_surface: Color::Rgb(179, 204, 210),   // #B3CCD2 深一阶天青瓷托
                bg_highlight: Color::Rgb(168, 196, 204), // #A8C4CC 烟雨青瓷选中行
                fg_primary: Color::Rgb(24, 38, 56),      // #182638 15｜靛青浓墨（10.3:1 利落正文）
                fg_bold: Color::Rgb(16, 24, 36),         // #101824 玄墨深靛（12.0:1 加粗强调）
                fg_secondary: Color::Rgb(45, 68, 90),    // #2D445A 深石青灰（栏目标题与状态栏）
                fg_muted: Color::Rgb(71, 94, 108),       // #475E6C 青灰远山（4.55:1 清晰弱提示）
                accent_brand: Color::Rgb(28, 90, 142),   // #1C5A8E 04｜石青深阶（主视觉、光标与激活项）
                accent_soft: Color::Rgb(76, 58, 134),    // #4C3A86 16｜青莲深阶（二级标题与复制胶囊）
                accent_green: Color::Rgb(26, 110, 74),   // #1A6E4A 12｜石绿深阶（健康配额与完成态）
                accent_amber: Color::Rgb(126, 74, 44),   // #7E4A2C 18｜栗赭（行内代码与温润对比）
                accent_red: Color::Rgb(172, 48, 38),     // #AC3026 02｜朱砂深阶（印章红告警与高负载）
                border_dim: Color::Rgb(150, 176, 182),   // #96B0B6 青瓷开片细框线
                border_accent: Color::Rgb(42, 104, 156), // #2A689C 04｜石青（聚焦输入框线）
                selection_bg: Color::Rgb(232, 220, 180), // #E8DCB4 暖宣鹅黄选区（冷底暖选一目了然）
                selection_fg: Color::Rgb(24, 38, 56),    // #182638 靛青浓墨
                scrim_rgb: (162, 182, 188),
                scrim_fg_rgb: (104, 122, 128),
                is_light: true,
            },
            Self::ClaudePitch => Theme {
                bg_base: Color::Rgb(14, 14, 13),        // #0E0E0D
                bg_panel: Color::Rgb(14, 14, 13),       // #0E0E0D
                bg_surface: Color::Rgb(28, 27, 25),     // #1C1B19
                bg_highlight: Color::Rgb(46, 43, 40),   // #2E2B28
                fg_primary: Color::Rgb(247, 243, 235),  // #F7F3EB
                fg_bold: Color::Rgb(255, 255, 255),     // #FFFFFF
                fg_secondary: Color::Rgb(217, 210, 197), // #D9D2C5
                fg_muted: Color::Rgb(138, 129, 119),    // #8A8177
                accent_brand: Color::Rgb(226, 125, 92), // #E27D5C
                accent_soft: Color::Rgb(235, 150, 122), // #EB967A
                accent_green: Color::Rgb(130, 192, 118), // #82C076
                accent_amber: Color::Rgb(240, 190, 89), // #F0BE59
                accent_red: Color::Rgb(224, 82, 60),    // #E0523C
                border_dim: Color::Rgb(74, 68, 63),     // #4A443F
                border_accent: Color::Rgb(226, 125, 92), // #E27D5C
                selection_bg: Color::Rgb(98, 66, 48),
                selection_fg: Color::Rgb(255, 252, 246),
                scrim_rgb: (4, 4, 4),
                scrim_fg_rgb: (36, 34, 32),
                is_light: false,
            },
            Self::ClaudePaper => Theme {
                bg_base: Color::Rgb(222, 214, 193),      // #DED6C1 古籍护眼竹纸（柔润暖纸、低蓝光无白眩光）
                bg_panel: Color::Rgb(222, 214, 193),     // #DED6C1 古籍护眼竹纸
                bg_surface: Color::Rgb(210, 200, 177),   // #D2C8B1 深一阶纸托浮层
                bg_highlight: Color::Rgb(201, 189, 163), // #C9BDA3 素笺折痕选中行
                fg_primary: Color::Rgb(36, 32, 26),      // #24201A 松烟古墨（11.1:1 久看清晰）
                fg_bold: Color::Rgb(22, 18, 14),         // #16120E 徽墨浓黑（加粗强调）
                fg_secondary: Color::Rgb(78, 67, 54),    // #4E4336 熟褐棕墨（栏目标题与状态栏）
                fg_muted: Color::Rgb(98, 88, 74),        // #62584A 淡茶灰（4.8:1 清晰弱提示）
                accent_brand: Color::Rgb(158, 56, 30),   // #9E381E 印泥朱赭（主视觉、光标与激活项）
                accent_soft: Color::Rgb(42, 92, 134),    // #2A5C86 蓝靛墨（二级标题与复制胶囊）
                accent_green: Color::Rgb(34, 100, 58),   // #22643A 竹青石绿（健康配额与完成态）
                accent_amber: Color::Rgb(128, 78, 22),   // #804E16 琥珀茶褐（行内代码与三级标题）
                accent_red: Color::Rgb(170, 40, 42),     // #AA282A 印章绛红（告警与高负载）
                border_dim: Color::Rgb(176, 166, 143),   // #B0A68F 素纸压线细框
                border_accent: Color::Rgb(158, 56, 30),  // #9E381E 印泥朱赭聚焦输入框线
                selection_bg: Color::Rgb(191, 209, 214), // #BFD1D6 浅青烟选区（冷暖区分明确）
                selection_fg: Color::Rgb(28, 25, 21),    // #1C1915 松烟深墨
                scrim_rgb: (186, 177, 158),
                scrim_fg_rgb: (124, 116, 100),
                is_light: true,
            },
            Self::AgedParchment => {
                use crate::ui::aged_paper::{
                    CINNABAR_BORDER_RGB, INK_PRIMARY_RGB, PAPER_BASE_RGB, PAPER_OXIDIZED_RGB,
                };
                let cinnabar = Color::Rgb(
                    CINNABAR_BORDER_RGB.0,
                    CINNABAR_BORDER_RGB.1,
                    CINNABAR_BORDER_RGB.2,
                );
                let paper = Color::Rgb(PAPER_BASE_RGB.0, PAPER_BASE_RGB.1, PAPER_BASE_RGB.2);
                let ink = Color::Rgb(INK_PRIMARY_RGB.0, INK_PRIMARY_RGB.1, INK_PRIMARY_RGB.2);
                Theme {
                    bg_base: paper,                          // #E0CFAE 陈年宣纸/竹纸主色
                    bg_panel: paper,                         // #E0CFAE 陈年宣纸/竹纸主色
                    bg_surface: Color::Rgb(206, 187, 152),   // #CEBB98 浮层旧纸衬托
                    bg_highlight: Color::Rgb(198, 176, 138), // #C6B08A 微渍陈纸选中行
                    fg_primary: ink,                         // #2C2620 正文松烟墨色
                    fg_bold: Color::Rgb(28, 22, 18),         // #1C1612 浓墨加粗强调
                    fg_secondary: Color::Rgb(86, 68, 52),    // #564434 熟褐棕墨
                    fg_muted: Color::Rgb(112, 94, 74),       // #705E4A 淡墨褐次级提示
                    accent_brand: cinnabar,                  // #A53A30 朱丝栏/印泥朱红
                    accent_soft: Color::Rgb(46, 88, 118),    // #2E5876 古籍花青蓝靛
                    accent_green: Color::Rgb(54, 104, 68),   // #366844 松柏石绿
                    accent_amber: Color::Rgb(138, 82, 32),   // #8A5220 古铜赭石
                    accent_red: cinnabar,                    // #A53A30 朱砂批注告警
                    border_dim: Color::Rgb(138, 116, 90),    // #8A745A 乌丝栏淡墨褐
                    border_accent: cinnabar,                 // #A53A30 朱丝栏暗朱红
                    selection_bg: Color::Rgb(186, 198, 196), // #BAC6C4 青灰绫绢选区
                    selection_fg: Color::Rgb(32, 27, 22),    // #201B16 浓松烟墨
                    scrim_rgb: PAPER_OXIDIZED_RGB,           // #B29870 边缘受潮氧化深褐
                    scrim_fg_rgb: (118, 100, 78),
                    is_light: true,
                }
            }
        }
    }
}

/// Unified Claude Code CLI theme (Anthropic palette with dynamic base-color coordination).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub bg_base: Color,
    pub bg_panel: Color,
    pub bg_surface: Color,
    pub bg_highlight: Color,
    pub fg_primary: Color,
    pub fg_bold: Color,
    pub fg_secondary: Color,
    pub fg_muted: Color,
    pub accent_brand: Color,
    pub accent_soft: Color,
    pub accent_green: Color,
    pub accent_amber: Color,
    pub accent_red: Color,
    pub border_dim: Color,
    pub border_accent: Color,
    pub selection_bg: Color,
    pub selection_fg: Color,
    pub scrim_rgb: (u8, u8, u8),
    pub scrim_fg_rgb: (u8, u8, u8),
    pub is_light: bool,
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
