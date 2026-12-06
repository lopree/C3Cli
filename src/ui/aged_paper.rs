use crate::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use std::sync::{Mutex, OnceLock};
use unicode_width::UnicodeWidthStr;

/// Primary aged Xuan/bamboo paper base RGB (`#E0CFAE`).
pub const PAPER_BASE_RGB: (u8, u8, u8) = (224, 207, 174);

/// Oxidized / damp book-margin dark amber-brown RGB (`#B29870`).
pub const PAPER_OXIDIZED_RGB: (u8, u8, u8) = (178, 152, 112);

/// Pine-soot ink (`松烟墨`) foreground RGB (`#2C2620`), avoiding harsh pure black.
pub const INK_PRIMARY_RGB: (u8, u8, u8) = (44, 38, 32);

/// Cinnabar ruling (`朱丝栏`) crimson border & annotation RGB (`#A53A30`).
pub const CINNABAR_BORDER_RGB: (u8, u8, u8) = (165, 58, 48);

/// Deterministic fixed seed so keyboard-driven redraws never shimmer or flicker.
pub const AGED_PAPER_SEED: u64 = 0x5855_414E_5A48_4921;

/// Sparse Braille & dot fiber glyphs used on blank paper cells for tactile relief.
pub const FIBER_GLYPHS: [&str; 5] = ["·", "⠂", "⠄", "⠐", "⠠"];

/// Returns `true` when a `COLORTERM` value indicates 24-bit TrueColor terminal support.
pub fn colorterm_supports_truecolor(colorterm: Option<&str>) -> bool {
    let Some(val) = colorterm else {
        return false;
    };
    let lower = val.trim().to_ascii_lowercase();
    lower.contains("truecolor") || lower.contains("24bit")
}

/// Checks the current process environment (`COLORTERM`) for TrueColor capability.
pub fn supports_truecolor() -> bool {
    colorterm_supports_truecolor(std::env::var("COLORTERM").ok().as_deref())
}

/// Safe static ANSI-256 fallback theme when running Aged Parchment on non-TrueColor terminals.
pub fn fallback_static_theme() -> Theme {
    Theme {
        bg_base: Color::Indexed(223),
        bg_panel: Color::Indexed(223),
        bg_surface: Color::Indexed(187),
        bg_highlight: Color::Indexed(180),
        fg_primary: Color::Indexed(235),
        fg_bold: Color::Indexed(232),
        fg_secondary: Color::Indexed(94),
        fg_muted: Color::Indexed(137),
        accent_brand: Color::Indexed(124),
        accent_soft: Color::Indexed(24),
        accent_green: Color::Indexed(22),
        accent_amber: Color::Indexed(130),
        accent_red: Color::Indexed(124),
        border_dim: Color::Indexed(137),
        border_accent: Color::Indexed(124),
        selection_bg: Color::Indexed(187),
        selection_fg: Color::Indexed(232),
        scrim_rgb: PAPER_OXIDIZED_RGB,
        scrim_fg_rgb: (118, 100, 78),
        is_light: true,
    }
}

/// Deterministic SplitMix64 spatial hash for integer grid coordinates `(ix, iy)`.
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
    let h = hash2d(ix, iy, seed);
    ((h >> 40) as f32) / 16_777_215.0
}

#[inline]
fn quintic(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// 2D quintic-interpolated smooth Value Noise returning `[0.0, 1.0]`.
pub fn value_noise_2d(x: f32, y: f32, seed: u64) -> f32 {
    let x0_f = x.floor();
    let y0_f = y.floor();
    let ix0 = x0_f as i64;
    let iy0 = y0_f as i64;
    let ix1 = ix0.saturating_add(1);
    let iy1 = iy0.saturating_add(1);

    let fx = quintic((x - x0_f).clamp(0.0, 1.0));
    let fy = quintic((y - y0_f).clamp(0.0, 1.0));

    let v00 = hash_to_unit_f32(ix0, iy0, seed);
    let v10 = hash_to_unit_f32(ix1, iy0, seed);
    let v01 = hash_to_unit_f32(ix0, iy1, seed);
    let v11 = hash_to_unit_f32(ix1, iy1, seed);

    let nx0 = lerp_f32(v00, v10, fx);
    let nx1 = lerp_f32(v01, v11, fx);
    lerp_f32(nx0, nx1, fy).clamp(0.0, 1.0)
}

/// Two-octave fractal Brownian motion noise returning `[0.0, 1.0]`.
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

type VignetteCacheEntry = (Rect, Vec<f32>);

static PAPER_TILE_LUT: OnceLock<Box<[PaperTileCell]>> = OnceLock::new();
static VIGNETTE_CACHE: OnceLock<Mutex<Option<VignetteCacheEntry>>> = OnceLock::new();

fn paper_tile_lut() -> &'static [PaperTileCell] {
    PAPER_TILE_LUT
        .get_or_init(|| {
            let mut cells = Vec::with_capacity(PAPER_TILE_W * PAPER_TILE_H);
            for y in 0..PAPER_TILE_H {
                let wy = (y as f32) * 2.0;
                for x in 0..PAPER_TILE_W {
                    let wx = x as f32;
                    let macro_mottle =
                        fbm_noise_2d(wx * 0.042 + 3.1, wy * 0.042 + 7.4, AGED_PAPER_SEED);
                    let stain_field = fbm_noise_2d(
                        wx * 0.021 + 19.7,
                        wy * 0.021 + 11.3,
                        AGED_PAPER_SEED ^ 0xA24B_AED4_963E_E407,
                    );
                    let tea_spot = ((stain_field - 0.58).max(0.0) / 0.42).clamp(0.0, 1.0);
                    let tea_ring = (1.0 - ((stain_field - 0.58).abs() / 0.06).min(1.0)) * 0.16;
                    let stain_weight = ((macro_mottle - 0.45) * 0.28 + tea_spot * 0.48 + tea_ring)
                        .clamp(0.0, 0.72);
                    let dry_patch = ((0.38 - macro_mottle).max(0.0) / 0.38) * 5.0;
                    let micro_h =
                        hash2d(x as i64, y as i64, AGED_PAPER_SEED ^ 0xD6E8_FEB8_6659_FD93);
                    let grain = (((micro_h & 0xFF) as f32 / 255.0) - 0.5) * 7.0;
                    let tea_warm = tea_spot * 6.0;
                    cells.push(PaperTileCell {
                        stain_weight,
                        dry_patch,
                        grain,
                        tea_warm,
                    });
                }
            }
            cells.into_boxed_slice()
        })
        .as_ref()
}

fn compute_vignette_cell(x: u16, y: u16, viewport: Rect) -> f32 {
    let vw = viewport.width.max(1) as f32;
    let vh = viewport.height.max(1) as f32;
    let cx = viewport.x as f32 + (vw - 1.0) * 0.5;
    let cy = viewport.y as f32 + (vh - 1.0) * 0.5;
    let half_w = (vw * 0.5).max(1.0);
    let half_h_phys = (vh * 0.5 * 2.0).max(1.0);
    let dx_phys = x as f32 - cx;
    let dy_phys = (y as f32 - cy) * 2.0;
    let half_diag_phys = (half_w * half_w + half_h_phys * half_h_phys)
        .sqrt()
        .max(1.0);
    let radial_phys =
        ((dx_phys * dx_phys + dy_phys * dy_phys).sqrt() / half_diag_phys).clamp(0.0, 1.0);
    let edge_box = (dx_phys.abs() / half_w)
        .max(dy_phys.abs() / half_h_phys)
        .clamp(0.0, 1.0);
    let vig_raw = ((radial_phys * 0.65 + edge_box * 0.35 - 0.24).max(0.0) / 0.76).clamp(0.0, 1.0);
    vig_raw.powf(1.45) * 0.72
}

fn with_vignette_lut<R>(viewport: Rect, f: impl FnOnce(&[f32]) -> R) -> R {
    let lock = VIGNETTE_CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let needs_rebuild = !matches!(guard.as_ref(), Some((cached_vp, _)) if *cached_vp == viewport);
    if needs_rebuild {
        let w = usize::from(viewport.width);
        let h = usize::from(viewport.height);
        let mut table = Vec::with_capacity(w * h);
        for dy in 0..viewport.height {
            let y = viewport.y.saturating_add(dy);
            for dx in 0..viewport.width {
                let x = viewport.x.saturating_add(dx);
                table.push(compute_vignette_cell(x, y, viewport));
            }
        }
        *guard = Some((viewport, table));
    }
    let (_, table) = guard.as_ref().expect("vignette lut initialized");
    f(table)
}

#[inline]
fn sample_aged_paper_rgb_fast(
    x: u16,
    y: u16,
    viewport: Rect,
    scroll_offset: usize,
    vignette_lut: &[f32],
    tile_lut: &[PaperTileCell],
) -> (u8, u8, u8) {
    let vignette =
        if x >= viewport.x && x < viewport.right() && y >= viewport.y && y < viewport.bottom() {
            let dx = usize::from(x - viewport.x);
            let dy = usize::from(y - viewport.y);
            vignette_lut
                .get(dy * usize::from(viewport.width) + dx)
                .copied()
                .unwrap_or_else(|| compute_vignette_cell(x, y, viewport))
        } else {
            compute_vignette_cell(x, y, viewport)
        };

    let sy_u = usize::from(y).wrapping_add(scroll_offset);
    let tx = usize::from(x) & (PAPER_TILE_W - 1);
    let ty = sy_u & (PAPER_TILE_H - 1);
    let cell = tile_lut[ty * PAPER_TILE_W + tx];

    let laid_rib = if sy_u.is_multiple_of(5) { -1.6 } else { 0.8 };
    let chain_rib = if usize::from(x).is_multiple_of(11) {
        -1.2
    } else {
        0.0
    };

    let mix_oxidized = (vignette + cell.stain_weight * 0.78).clamp(0.0, 0.94);
    let mut r = lerp_f32(
        f32::from(PAPER_BASE_RGB.0),
        f32::from(PAPER_OXIDIZED_RGB.0),
        mix_oxidized,
    );
    let mut g = lerp_f32(
        f32::from(PAPER_BASE_RGB.1),
        f32::from(PAPER_OXIDIZED_RGB.1),
        mix_oxidized,
    );
    let mut b = lerp_f32(
        f32::from(PAPER_BASE_RGB.2),
        f32::from(PAPER_OXIDIZED_RGB.2),
        mix_oxidized,
    );

    r += cell.dry_patch + cell.grain + laid_rib + chain_rib + cell.tea_warm * 0.35;
    g += cell.dry_patch * 0.85 + cell.grain * 0.92 + laid_rib + chain_rib;
    b += cell.dry_patch * 0.55 + cell.grain * 0.82 + laid_rib * 0.9 - cell.tea_warm;

    (
        r.round().clamp(140.0, 238.0) as u8,
        g.round().clamp(118.0, 224.0) as u8,
        b.round().clamp(84.0, 196.0) as u8,
    )
}

/// Samples the procedural three-layer aged parchment background RGB for cell `(x, y)`
/// using the precomputed viewport vignette LUT and periodic 256×512 parchment grain tile.
#[allow(dead_code)]
pub fn sample_aged_paper_rgb(x: u16, y: u16, viewport: Rect, scroll_offset: usize) -> (u8, u8, u8) {
    let tile_lut = paper_tile_lut();
    with_vignette_lut(viewport, |vig_lut| {
        sample_aged_paper_rgb_fast(x, y, viewport, scroll_offset, vig_lut, tile_lut)
    })
}

/// Samples an optional tactile fiber speck (`'·'`, `'⠂'`, `'⠄'`, `'⠐'`, `'⠠'`) for a blank cell.
///
/// The foreground color is strictly `12..=18` RGB steps darker than `bg_rgb`.
pub fn sample_fiber_speck(
    x: u16,
    y: u16,
    scroll_offset: usize,
    bg_rgb: (u8, u8, u8),
) -> Option<(&'static str, Color)> {
    let sy = (y as u64).wrapping_add(scroll_offset as u64) as i64;
    let h = hash2d(i64::from(x), sy, AGED_PAPER_SEED ^ 0x9E37_79B9_7F4A_7C15);
    // ~4.3% density (11/256), suppressed cleanly at deterministic spacing.
    if (h & 0xFF) >= 11 {
        return None;
    }
    let glyph = FIBER_GLYPHS[((h >> 12) as usize) % FIBER_GLYPHS.len()];
    let delta = 12 + (((h >> 8) % 7) as u8); // 12..=18 darker steps
    let fg = Color::Rgb(
        bg_rgb.0.saturating_sub(delta),
        bg_rgb.1.saturating_sub(delta),
        bg_rgb.2.saturating_sub(delta),
    );
    Some((glyph, fg))
}

#[inline]
fn is_trailing_half_of_wide_char(buf: &Buffer, x: u16, y: u16) -> bool {
    x > buf.area.x && buf[(x - 1, y)].symbol().width() > 1
}

/// Renders procedural aged parchment texture directly into `buf` across `area`.
pub fn render_aged_paper_bg(buf: &mut Buffer, area: Rect, scroll_offset: usize) {
    render_aged_paper_pane_scroll(buf, area, area, scroll_offset);
}

/// Renders aged parchment texture for a sub-pane (`pane_inner`) using a shared outer `viewport`
/// so vignette continuity holds across columns while stains/fibers scroll with `scroll_offset`.
pub fn render_aged_paper_pane_scroll(
    buf: &mut Buffer,
    pane_inner: Rect,
    viewport: Rect,
    scroll_offset: usize,
) {
    let x_start = pane_inner.x.max(buf.area.x);
    let y_start = pane_inner.y.max(buf.area.y);
    let x_end = pane_inner.right().min(buf.area.right());
    let y_end = pane_inner.bottom().min(buf.area.bottom());
    if x_start >= x_end || y_start >= y_end {
        return;
    }

    let ink_fg = Color::Rgb(INK_PRIMARY_RGB.0, INK_PRIMARY_RGB.1, INK_PRIMARY_RGB.2);
    let tile_lut = paper_tile_lut();
    with_vignette_lut(viewport, |vig_lut| {
        for y in y_start..y_end {
            for x in x_start..x_end {
                let bg_rgb =
                    sample_aged_paper_rgb_fast(x, y, viewport, scroll_offset, vig_lut, tile_lut);
                let is_wide_tail = is_trailing_half_of_wide_char(buf, x, y);
                let cell = &mut buf[(x, y)];
                cell.set_bg(Color::Rgb(bg_rgb.0, bg_rgb.1, bg_rgb.2));
                if cell.symbol() == " " && !is_wide_tail {
                    if let Some((glyph, fg)) = sample_fiber_speck(x, y, scroll_offset, bg_rgb) {
                        cell.set_symbol(glyph);
                        cell.set_fg(fg);
                    } else {
                        cell.set_fg(ink_fg);
                    }
                }
            }
        }
    });
}

#[inline]
fn scroll_for_point(x: u16, y: u16, scroll_regions: &[(Rect, usize)]) -> usize {
    for &(rect, scroll) in scroll_regions {
        if x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom() {
            return scroll;
        }
    }
    0
}

/// Restores tactile fiber specks on blank background cells after transparent widgets (`Paragraph`,
/// `Block`, `List`) have emitted plain spaces over the parchment backdrop.
pub fn restore_blank_paper_fibers(
    buf: &mut Buffer,
    area: Rect,
    viewport: Rect,
    scroll_regions: &[(Rect, usize)],
    cursor_pos: Option<(u16, u16)>,
) {
    let x_start = area.x.max(buf.area.x);
    let y_start = area.y.max(buf.area.y);
    let x_end = area.right().min(buf.area.right());
    let y_end = area.bottom().min(buf.area.bottom());
    if x_start >= x_end || y_start >= y_end {
        return;
    }

    let tile_lut = paper_tile_lut();
    with_vignette_lut(viewport, |vig_lut| {
        for y in y_start..y_end {
            for x in x_start..x_end {
                if cursor_pos == Some((x, y)) {
                    continue;
                }
                let scroll = scroll_for_point(x, y, scroll_regions);
                let bg_rgb = sample_aged_paper_rgb_fast(x, y, viewport, scroll, vig_lut, tile_lut);
                let expected_bg = Color::Rgb(bg_rgb.0, bg_rgb.1, bg_rgb.2);
                if is_trailing_half_of_wide_char(buf, x, y) {
                    if buf[(x, y)].bg == Color::Reset {
                        buf[(x, y)].set_bg(expected_bg);
                    }
                    continue;
                }
                let left_is_space = x > x_start && buf[(x - 1, y)].symbol() == " ";
                let right_is_space = x + 1 < x_end && buf[(x + 1, y)].symbol() == " ";
                let cell = &buf[(x, y)];
                if cell.symbol() != " " || cell.bg != expected_bg || !cell.modifier.is_empty() {
                    continue;
                }
                // Only populate isolated interior blank margins so dots never crowd glyphs or borders.
                if !left_is_space || !right_is_space {
                    continue;
                }
                if let Some((glyph, fg)) = sample_fiber_speck(x, y, scroll, bg_rgb) {
                    let mut_cell = &mut buf[(x, y)];
                    mut_cell.set_symbol(glyph);
                    mut_cell.set_fg(fg);
                }
            }
        }
    });
}

/// Checks whether a frame contains the exact base theme metadata expected for `AgedParchment`.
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
