use crate::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use std::sync::{Mutex, OnceLock};
use unicode_width::UnicodeWidthStr;

pub const PAPER_BASE_RGB: (u8, u8, u8) = (224, 207, 174);
pub const PAPER_OXIDIZED_RGB: (u8, u8, u8) = (178, 152, 112);
pub const INK_PRIMARY_RGB: (u8, u8, u8) = (44, 38, 32);
pub const CINNABAR_BORDER_RGB: (u8, u8, u8) = (165, 58, 48);
pub const AGED_PAPER_SEED: u64 = 0x5855_414E_5A48_4921;
pub const FIBER_GLYPHS: [&str; 5] = ["·", "⠂", "⠄", "⠐", "⠠"];

pub fn colorterm_supports_truecolor(colorterm: Option<&str>) -> bool {
    colorterm.is_some_and(|v| {
        let l = v.trim().to_ascii_lowercase();
        l.contains("truecolor") || l.contains("24bit")
    })
}

pub fn supports_truecolor() -> bool {
    colorterm_supports_truecolor(std::env::var("COLORTERM").ok().as_deref())
}

#[rustfmt::skip]
pub fn fallback_static_theme() -> Theme {
    let i = Color::Indexed;
    Theme {
        bg_base: i(223), bg_panel: i(223), bg_surface: i(187), bg_highlight: i(180),
        fg_primary: i(235), fg_bold: i(232), fg_secondary: i(94), fg_muted: i(137),
        accent_brand: i(124), accent_soft: i(24), accent_green: i(22), accent_amber: i(130),
        accent_red: i(124), border_dim: i(137), border_accent: i(124), selection_bg: i(187),
        selection_fg: i(232), scrim_rgb: PAPER_OXIDIZED_RGB, scrim_fg_rgb: (118, 100, 78), is_light: true,
    }
}

pub fn hash2d(ix: i64, iy: i64, seed: u64) -> u64 {
    let mut z = (ix as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (iy as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ seed.wrapping_mul(0x94D0_49BB_1331_11EB);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[inline]
fn hash_to_unit_f32(ix: i64, iy: i64, seed: u64) -> f32 {
    ((hash2d(ix, iy, seed) >> 40) as f32) / 16_777_215.0
}

#[inline]
fn quintic(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub fn value_noise_2d(x: f32, y: f32, seed: u64) -> f32 {
    let (x0, y0) = (x.floor(), y.floor());
    let (ix0, iy0) = (x0 as i64, y0 as i64);
    let (ix1, iy1) = (ix0.saturating_add(1), iy0.saturating_add(1));
    let (fx, fy) = (
        quintic((x - x0).clamp(0.0, 1.0)),
        quintic((y - y0).clamp(0.0, 1.0)),
    );
    let nx0 = lerp_f32(
        hash_to_unit_f32(ix0, iy0, seed),
        hash_to_unit_f32(ix1, iy0, seed),
        fx,
    );
    let nx1 = lerp_f32(
        hash_to_unit_f32(ix0, iy1, seed),
        hash_to_unit_f32(ix1, iy1, seed),
        fx,
    );
    lerp_f32(nx0, nx1, fy).clamp(0.0, 1.0)
}

pub fn fbm_noise_2d(x: f32, y: f32, seed: u64) -> f32 {
    let o1 = value_noise_2d(x, y, seed);
    let o2 = value_noise_2d(
        x * 2.03 + 17.1,
        y * 2.07 + 31.7,
        seed ^ 0x517C_C1B7_2722_0A95,
    );
    (o1 * 0.65 + o2 * 0.35).clamp(0.0, 1.0)
}

const PAPER_TILE_W: usize = 256;
const PAPER_TILE_H: usize = 512;

#[derive(Clone, Copy)]
struct PaperTileCell {
    stain_weight: f32,
    dry_patch: f32,
    grain: f32,
    tea_warm: f32,
}

static PAPER_TILE_LUT: OnceLock<Box<[PaperTileCell]>> = OnceLock::new();
type VignetteCacheEntry = (Rect, Vec<f32>);
static VIGNETTE_CACHE: OnceLock<Mutex<Option<VignetteCacheEntry>>> = OnceLock::new();

fn paper_tile_lut() -> &'static [PaperTileCell] {
    PAPER_TILE_LUT
        .get_or_init(|| {
            let mut cells = Vec::with_capacity(PAPER_TILE_W * PAPER_TILE_H);
            for y in 0..PAPER_TILE_H {
                let wy = (y as f32) * 2.0;
                for x in 0..PAPER_TILE_W {
                    let wx = x as f32;
                    let mottle = fbm_noise_2d(wx * 0.042 + 3.1, wy * 0.042 + 7.4, AGED_PAPER_SEED);
                    let stain = fbm_noise_2d(
                        wx * 0.021 + 19.7,
                        wy * 0.021 + 11.3,
                        AGED_PAPER_SEED ^ 0xA24B_AED4_963E_E407,
                    );
                    let spot = ((stain - 0.58).max(0.0) / 0.42).clamp(0.0, 1.0);
                    let ring = (1.0 - ((stain - 0.58).abs() / 0.06).min(1.0)) * 0.16;
                    let mh = hash2d(x as i64, y as i64, AGED_PAPER_SEED ^ 0xD6E8_FEB8_6659_FD93);
                    cells.push(PaperTileCell {
                        stain_weight: ((mottle - 0.45) * 0.28 + spot * 0.48 + ring)
                            .clamp(0.0, 0.72),
                        dry_patch: ((0.38 - mottle).max(0.0) / 0.38) * 5.0,
                        grain: (((mh & 0xFF) as f32 / 255.0) - 0.5) * 7.0,
                        tea_warm: spot * 6.0,
                    });
                }
            }
            cells.into_boxed_slice()
        })
        .as_ref()
}

fn compute_vignette_cell(x: u16, y: u16, vp: Rect) -> f32 {
    let (vw, vh) = (vp.width.max(1) as f32, vp.height.max(1) as f32);
    let (hw, hh) = ((vw * 0.5).max(1.0), vh.max(1.0));
    let dx = x as f32 - (vp.x as f32 + (vw - 1.0) * 0.5);
    let dy = (y as f32 - (vp.y as f32 + (vh - 1.0) * 0.5)) * 2.0;
    let radial = ((dx * dx + dy * dy).sqrt() / (hw * hw + hh * hh).sqrt().max(1.0)).clamp(0.0, 1.0);
    let edge = (dx.abs() / hw).max(dy.abs() / hh).clamp(0.0, 1.0);
    (((radial * 0.65 + edge * 0.35 - 0.24).max(0.0) / 0.76).clamp(0.0, 1.0)).powf(1.45) * 0.72
}

fn with_vignette_lut<R>(vp: Rect, f: impl FnOnce(&[f32]) -> R) -> R {
    let mut g = VIGNETTE_CACHE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !matches!(g.as_ref(), Some((cv, _)) if *cv == vp) {
        let mut table = Vec::with_capacity(usize::from(vp.width) * usize::from(vp.height));
        for dy in 0..vp.height {
            for dx in 0..vp.width {
                table.push(compute_vignette_cell(
                    vp.x.saturating_add(dx),
                    vp.y.saturating_add(dy),
                    vp,
                ));
            }
        }
        *g = Some((vp, table));
    }
    f(&g.as_ref().expect("vignette lut").1)
}

#[inline]
fn sample_aged_paper_rgb_fast(
    x: u16,
    y: u16,
    vp: Rect,
    scroll: usize,
    vig: &[f32],
    tile: &[PaperTileCell],
) -> (u8, u8, u8) {
    let vignette = if x >= vp.x && x < vp.right() && y >= vp.y && y < vp.bottom() {
        vig.get(usize::from(y - vp.y) * usize::from(vp.width) + usize::from(x - vp.x))
            .copied()
            .unwrap_or_else(|| compute_vignette_cell(x, y, vp))
    } else {
        compute_vignette_cell(x, y, vp)
    };
    let sy = usize::from(y).wrapping_add(scroll);
    let cell =
        tile[(sy & (PAPER_TILE_H - 1)) * PAPER_TILE_W + (usize::from(x) & (PAPER_TILE_W - 1))];
    let laid = if sy.is_multiple_of(5) { -1.6 } else { 0.8 };
    let chain = if usize::from(x).is_multiple_of(11) {
        -1.2
    } else {
        0.0
    };
    let mix = (vignette + cell.stain_weight * 0.78).clamp(0.0, 0.94);
    let r = lerp_f32(
        f32::from(PAPER_BASE_RGB.0),
        f32::from(PAPER_OXIDIZED_RGB.0),
        mix,
    ) + cell.dry_patch
        + cell.grain
        + laid
        + chain
        + cell.tea_warm * 0.35;
    let g = lerp_f32(
        f32::from(PAPER_BASE_RGB.1),
        f32::from(PAPER_OXIDIZED_RGB.1),
        mix,
    ) + cell.dry_patch * 0.85
        + cell.grain * 0.92
        + laid
        + chain;
    let b = lerp_f32(
        f32::from(PAPER_BASE_RGB.2),
        f32::from(PAPER_OXIDIZED_RGB.2),
        mix,
    ) + cell.dry_patch * 0.55
        + cell.grain * 0.82
        + laid * 0.9
        - cell.tea_warm;
    (
        r.round().clamp(140.0, 238.0) as u8,
        g.round().clamp(118.0, 224.0) as u8,
        b.round().clamp(84.0, 196.0) as u8,
    )
}

#[allow(dead_code)]
pub fn sample_aged_paper_rgb(x: u16, y: u16, vp: Rect, scroll: usize) -> (u8, u8, u8) {
    let tile = paper_tile_lut();
    with_vignette_lut(vp, |vig| {
        sample_aged_paper_rgb_fast(x, y, vp, scroll, vig, tile)
    })
}

pub fn sample_fiber_speck(
    x: u16,
    y: u16,
    scroll: usize,
    bg: (u8, u8, u8),
) -> Option<(&'static str, Color)> {
    let h = hash2d(
        i64::from(x),
        (y as u64).wrapping_add(scroll as u64) as i64,
        AGED_PAPER_SEED ^ 0x9E37_79B9_7F4A_7C15,
    );
    ((h & 0xFF) < 11).then(|| {
        let d = 12 + (((h >> 8) % 7) as u8);
        (
            FIBER_GLYPHS[((h >> 12) as usize) % FIBER_GLYPHS.len()],
            Color::Rgb(
                bg.0.saturating_sub(d),
                bg.1.saturating_sub(d),
                bg.2.saturating_sub(d),
            ),
        )
    })
}

#[inline]
fn is_trailing_half_of_wide_char(buf: &Buffer, x: u16, y: u16) -> bool {
    x > buf.area.x && buf[(x - 1, y)].symbol().width() > 1
}

fn clamp_bounds(r: Rect, b: Rect) -> Option<(u16, u16, u16, u16)> {
    let (xs, ys, xe, ye) = (
        r.x.max(b.x),
        r.y.max(b.y),
        r.right().min(b.right()),
        r.bottom().min(b.bottom()),
    );
    (xs < xe && ys < ye).then_some((xs, ys, xe, ye))
}

pub fn render_aged_paper_bg(buf: &mut Buffer, area: Rect, scroll: usize) {
    render_aged_paper_pane_scroll(buf, area, area, scroll);
}

pub fn render_aged_paper_pane_scroll(buf: &mut Buffer, pane: Rect, vp: Rect, scroll: usize) {
    let Some((xs, ys, xe, ye)) = clamp_bounds(pane, buf.area) else {
        return;
    };
    let (ink, tile) = (
        Color::Rgb(INK_PRIMARY_RGB.0, INK_PRIMARY_RGB.1, INK_PRIMARY_RGB.2),
        paper_tile_lut(),
    );
    with_vignette_lut(vp, |vig| {
        for y in ys..ye {
            for x in xs..xe {
                let bg = sample_aged_paper_rgb_fast(x, y, vp, scroll, vig, tile);
                let tail = is_trailing_half_of_wide_char(buf, x, y);
                let cell = &mut buf[(x, y)];
                cell.set_bg(Color::Rgb(bg.0, bg.1, bg.2));
                if cell.symbol() == " " && !tail {
                    if let Some((g, fg)) = sample_fiber_speck(x, y, scroll, bg) {
                        cell.set_symbol(g);
                        cell.set_fg(fg);
                    } else {
                        cell.set_fg(ink);
                    }
                }
            }
        }
    });
}

pub fn restore_blank_paper_fibers(
    buf: &mut Buffer,
    area: Rect,
    vp: Rect,
    scroll_regions: &[(Rect, usize)],
    cursor_pos: Option<(u16, u16)>,
) {
    let Some((xs, ys, xe, ye)) = clamp_bounds(area, buf.area) else {
        return;
    };
    let tile = paper_tile_lut();
    with_vignette_lut(vp, |vig| {
        for y in ys..ye {
            for x in xs..xe {
                if cursor_pos == Some((x, y)) {
                    continue;
                }
                let scroll = scroll_regions
                    .iter()
                    .find_map(|&(r, s)| {
                        (x >= r.x && x < r.right() && y >= r.y && y < r.bottom()).then_some(s)
                    })
                    .unwrap_or(0);
                let bg = sample_aged_paper_rgb_fast(x, y, vp, scroll, vig, tile);
                let expected = Color::Rgb(bg.0, bg.1, bg.2);
                if is_trailing_half_of_wide_char(buf, x, y) {
                    if buf[(x, y)].bg == Color::Reset {
                        buf[(x, y)].set_bg(expected);
                    }
                    continue;
                }
                if x > xs
                    && x + 1 < xe
                    && buf[(x - 1, y)].symbol() == " "
                    && buf[(x + 1, y)].symbol() == " "
                    && buf[(x, y)].symbol() == " "
                    && buf[(x, y)].bg == expected
                    && buf[(x, y)].modifier.is_empty()
                    && let Some((g, fg)) = sample_fiber_speck(x, y, scroll, bg)
                {
                    let c = &mut buf[(x, y)];
                    c.set_symbol(g);
                    c.set_fg(fg);
                }
            }
        }
    });
}

#[cfg(test)]
pub fn aged_parchment_theme() -> Theme {
    crate::theme::ThemePreset::AgedParchment.theme()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_sampling_and_aspect_vignette_work() {
        let vp = Rect::new(0, 0, 120, 40);
        let a = sample_aged_paper_rgb(60, 20, vp, 0);
        let b = sample_aged_paper_rgb(60, 20, vp, 0);
        assert_eq!(a, b, "fixed seed sampling must be deterministic");

        // Edges/corners undergo heavier oxidation darkening than the center sheet.
        let center_luma = u16::from(a.0) + u16::from(a.1) + u16::from(a.2);
        let corner = sample_aged_paper_rgb(0, 0, vp, 0);
        let corner_luma = u16::from(corner.0) + u16::from(corner.1) + u16::from(corner.2);
        assert!(
            corner_luma + 25 < center_luma,
            "corner ({corner:?}) should be noticeably darker than center ({a:?})"
        );
    }

    #[test]
    fn scroll_offset_shifts_texture_and_fibers_cleanly() {
        let mut buf0 = Buffer::empty(Rect::new(0, 0, 80, 30));
        let mut buf5 = Buffer::empty(Rect::new(0, 0, 80, 30));
        let pane = Rect::new(20, 5, 40, 20);
        let vp = Rect::new(0, 0, 80, 30);

        render_aged_paper_pane_scroll(&mut buf0, pane, vp, 0);
        render_aged_paper_pane_scroll(&mut buf5, pane, vp, 5);

        // Moving viewport down by scroll_offset=5 shifts the stain/grain at (x=35, y=10)
        // when holding vignette radial term equal at the same screen coordinate is not subtracted;
        // verify specifically that the fiber speck map shifts strictly by delta_y == 5!
        let mut speck_positions_0 = Vec::new();
        let mut speck_positions_5 = Vec::new();
        for x in pane.x..pane.right() {
            if let Some((g, fg)) = sample_fiber_speck(x, 12, 0, PAPER_BASE_RGB) {
                speck_positions_0.push((x, g, fg));
            }
            if let Some((g, fg)) = sample_fiber_speck(x, 7, 5, PAPER_BASE_RGB) {
                speck_positions_5.push((x, g, fg));
            }
        }
        assert_eq!(speck_positions_0, speck_positions_5);

        // Check every rendered fiber speck cell has foreground darker by 12..=18 RGB steps.
        let mut saw_speck = false;
        for y in pane.y..pane.bottom() {
            for x in pane.x..pane.right() {
                let cell = &buf0[(x, y)];
                let sym = cell.symbol();
                if sym != " " {
                    assert!(
                        FIBER_GLYPHS.contains(&sym),
                        "unexpected non-fiber glyph '{sym}'"
                    );
                    saw_speck = true;
                    let (Color::Rgb(fr, fg_c, fb), Color::Rgb(br, bg_c, bb)) = (cell.fg, cell.bg)
                    else {
                        panic!("expected TrueColor fg/bg on fiber speck");
                    };
                    assert!(br.saturating_sub(fr) >= 12 && br.saturating_sub(fr) <= 18);
                    assert!(bg_c.saturating_sub(fg_c) >= 12 && bg_c.saturating_sub(fg_c) <= 18);
                    assert!(bb.saturating_sub(fb) >= 12 && bb.saturating_sub(fb) <= 18);
                }
            }
        }
        assert!(saw_speck, "expected sparse fiber specks across 40x20 pane");
    }

    #[test]
    fn render_preserves_existing_text_and_detects_colorterm() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 24, 6));
        buf[(4, 2)].set_symbol("墨");
        buf[(4, 2)].set_fg(Color::Rgb(44, 38, 32));
        buf[(6, 2)].set_symbol("A");

        render_aged_paper_bg(&mut buf, Rect::new(0, 0, 24, 6), 0);

        assert_eq!(buf[(4, 2)].symbol(), "墨");
        // Trailing cell (5, 2) after wide CJK char must stay untouched blank space.
        assert_eq!(buf[(5, 2)].symbol(), " ");
        assert_eq!(buf[(6, 2)].symbol(), "A");

        assert!(colorterm_supports_truecolor(Some("truecolor")));
        assert!(colorterm_supports_truecolor(Some("24bit")));
        assert!(colorterm_supports_truecolor(Some("TrueColor")));
        assert!(!colorterm_supports_truecolor(Some("256color")));
        assert!(!colorterm_supports_truecolor(None));

        let theme = aged_parchment_theme();
        assert_eq!(theme.bg_base, Color::Rgb(224, 207, 174));
        assert_eq!(theme.fg_primary, Color::Rgb(44, 38, 32));
        assert_eq!(theme.border_accent, Color::Rgb(165, 58, 48));
        assert_ne!(fallback_static_theme().bg_base, theme.bg_base);
    }
}
