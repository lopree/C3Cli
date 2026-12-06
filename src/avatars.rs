use crate::app::MessageRole;
use image::{ImageReader, Rgba, RgbaImage};
use ratatui::style::{Color, Style};
use ratatui::text::Span;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

pub const AVATAR_COLS: usize = 5;
pub const AVATAR_TERM_ROWS: usize = 2;
pub const AVATAR_CENTERED_ROWS: usize = 3;
pub const AVATAR_PX_ROWS: usize = AVATAR_TERM_ROWS * 2;

const EXTENSIONS: &[&str] = &["png", "webp", "jpg", "jpeg", "bmp", "ico"];
const CACHE_RECHECK_INTERVAL: Duration = Duration::from_millis(400);
const DEFAULT_PNG_SCALE: u32 = 8;

type AvatarGrid = [[Option<[u8; 4]>; AVATAR_COLS]; AVATAR_PX_ROWS];

#[derive(Clone)]
struct CachedAvatar {
    checked_at: Instant,
    path: Option<PathBuf>,
    modified: Option<SystemTime>,
    len: Option<u64>,
    grid: AvatarGrid,
}

#[derive(Default)]
struct AvatarCache {
    user: Option<CachedAvatar>,
    assistant: Option<CachedAvatar>,
    system: Option<CachedAvatar>,
}

static AVATAR_CACHE: OnceLock<Mutex<AvatarCache>> = OnceLock::new();

fn role_stem(role: MessageRole) -> &'static str {
    match role {
        MessageRole::User => "user",
        MessageRole::Assistant => "antigravity",
        MessageRole::System => "system",
    }
}

/// Resolves the directory containing customizable local avatar images (`user.png`, `antigravity.png`).
pub fn avatar_assets_dir() -> PathBuf {
    if let Some(custom) = std::env::var_os("RATATUI_ANTICLI_AVATAR_DIR")
        && !custom.is_empty()
    {
        return PathBuf::from(custom);
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        let beside_exe = exe_dir.join("assets").join("avatars");
        if beside_exe.is_dir() {
            return beside_exe;
        }
        if let Some(repo_root) = exe_dir.parent().and_then(|p| p.parent())
            && (repo_root.join("Cargo.toml").is_file() || repo_root.join("assets").is_dir())
        {
            return repo_root.join("assets").join("avatars");
        }
    }

    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("assets")
        .join("avatars")
}

/// Finds the first supported local image file matching `<role_stem>.<ext>` inside `dir`.
pub fn find_role_avatar_path(dir: &Path, role: MessageRole) -> Option<PathBuf> {
    let stem = role_stem(role);
    for ext in EXTENSIONS {
        let candidate = dir.join(format!("{stem}.{ext}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Ensures default crisp pixel-art PNG files exist inside `dir`, never overwriting user replacements.
pub fn ensure_default_avatars_in(dir: &Path) {
    if fs::create_dir_all(dir).is_err() {
        return;
    }

    for role in [
        MessageRole::User,
        MessageRole::Assistant,
        MessageRole::System,
    ] {
        if find_role_avatar_path(dir, role).is_some() {
            continue;
        }
        let target = dir.join(format!("{}.png", role_stem(role)));
        let grid = builtin_grid(role);
        let img = grid_to_scaled_rgba_image(&grid, DEFAULT_PNG_SCALE);
        let _ = img.save(&target);
    }
}

/// Ensures default avatar PNGs exist in [`avatar_assets_dir`], never overwriting existing files.
pub fn ensure_default_avatars() {
    let dir = avatar_assets_dir();
    ensure_default_avatars_in(&dir);
}

fn resolve_role_grid(role: MessageRole) -> AvatarGrid {
    let cache_lock = AVATAR_CACHE.get_or_init(|| Mutex::new(AvatarCache::default()));
    let Ok(mut cache) = cache_lock.lock() else {
        return builtin_grid(role);
    };

    let slot = match role {
        MessageRole::User => &mut cache.user,
        MessageRole::Assistant => &mut cache.assistant,
        MessageRole::System => &mut cache.system,
    };

    let now = Instant::now();
    if let Some(entry) = slot
        && now.duration_since(entry.checked_at) < CACHE_RECHECK_INTERVAL
    {
        return entry.grid;
    }

    let dir = avatar_assets_dir();
    let path = find_role_avatar_path(&dir, role);
    let (modified, len) = path
        .as_deref()
        .and_then(|p| fs::metadata(p).ok())
        .map(|m| (m.modified().ok(), Some(m.len())))
        .unwrap_or((None, None));

    if let Some(entry) = slot
        && entry.path == path
        && entry.modified == modified
        && entry.len == len
    {
        entry.checked_at = now;
        return entry.grid;
    }

    let grid = path
        .as_deref()
        .and_then(decode_avatar_grid_from_path)
        .unwrap_or_else(|| builtin_grid(role));

    *slot = Some(CachedAvatar {
        checked_at: now,
        path,
        modified,
        len,
        grid,
    });

    grid
}

/// Returns a compact `5 cols × 2 rows` half-block pixel avatar for `role`, hot-reloading local files.
#[cfg_attr(not(test), allow(dead_code))]
pub fn role_pixel_avatar(
    role: MessageRole,
    canvas_bg: Color,
) -> [Vec<Span<'static>>; AVATAR_TERM_ROWS] {
    let grid = resolve_role_grid(role);
    grid_to_spans(&grid, canvas_bg)
}

/// Returns the same compact `5 × 4` sprite shifted by 0.5 rows across `3` rows so its
/// vertical center (`subpixel y = 3.0`) aligns with the single-line timestamp on row `1`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn role_pixel_avatar_centered(
    role: MessageRole,
    canvas_bg: Color,
) -> [Vec<Span<'static>>; AVATAR_CENTERED_ROWS] {
    role_pixel_avatar_centered_on(role, canvas_bg, false)
}

/// Returns the 3-row centered pixel avatar, optionally omitting background fills on transparent cells
/// so textured canvases (such as Aged Parchment) show through.
pub fn role_pixel_avatar_centered_on(
    role: MessageRole,
    canvas_bg: Color,
    transparent_canvas: bool,
) -> [Vec<Span<'static>>; AVATAR_CENTERED_ROWS] {
    let grid = resolve_role_grid(role);
    grid_to_centered_spans(&grid, canvas_bg, transparent_canvas)
}

/// Loads and downsamples the avatar for `role` directly from `dir` without mutating global cache.
#[cfg_attr(not(test), allow(dead_code))]
pub fn load_avatar_rows_from_dir(
    dir: &Path,
    role: MessageRole,
    canvas_bg: Color,
) -> [Vec<Span<'static>>; AVATAR_TERM_ROWS] {
    let grid = find_role_avatar_path(dir, role)
        .as_deref()
        .and_then(decode_avatar_grid_from_path)
        .unwrap_or_else(|| builtin_grid(role));
    grid_to_spans(&grid, canvas_bg)
}

fn builtin_grid(role: MessageRole) -> AvatarGrid {
    const C: Option<[u8; 4]> = Some([224, 122, 88, 255]);
    const H: Option<[u8; 4]> = Some([168, 78, 48, 255]);
    const S: Option<[u8; 4]> = Some([246, 212, 186, 255]);
    const E: Option<[u8; 4]> = Some([28, 22, 20, 255]);
    const W: Option<[u8; 4]> = Some([242, 236, 226, 255]);

    const A: Option<[u8; 4]> = Some([246, 211, 101, 255]);
    const P: Option<[u8; 4]> = Some([222, 216, 208, 255]);
    const M: Option<[u8; 4]> = Some([148, 144, 156, 255]);
    const V: Option<[u8; 4]> = Some([26, 32, 46, 255]);
    const G: Option<[u8; 4]> = Some([110, 238, 224, 255]);
    const T: Option<[u8; 4]> = Some([217, 119, 87, 255]);

    const SY_A: Option<[u8; 4]> = Some([230, 180, 80, 255]);
    const SY_V: Option<[u8; 4]> = Some([28, 28, 34, 255]);
    const SY_G: Option<[u8; 4]> = Some([217, 119, 87, 255]);
    const SY_M: Option<[u8; 4]> = Some([140, 130, 120, 255]);

    match role {
        MessageRole::User => [
            [None, C, C, C, None],
            [H, S, S, S, H],
            [S, E, S, E, S],
            [None, C, W, C, None],
        ],
        MessageRole::Assistant => [
            [None, P, A, P, None],
            [M, V, V, V, M],
            [M, G, V, G, M],
            [None, T, P, T, None],
        ],
        MessageRole::System => [
            [None, SY_A, SY_A, SY_A, None],
            [SY_A, SY_V, SY_G, SY_V, SY_A],
            [SY_A, SY_V, SY_G, SY_V, SY_A],
            [None, SY_M, SY_M, SY_M, None],
        ],
    }
}

fn grid_to_scaled_rgba_image(grid: &AvatarGrid, scale: u32) -> RgbaImage {
    let w = AVATAR_COLS as u32 * scale;
    let h = AVATAR_PX_ROWS as u32 * scale;
    let mut img = RgbaImage::new(w, h);
    for (gy, row) in grid.iter().enumerate() {
        for (gx, cell) in row.iter().enumerate() {
            let px = Rgba(cell.unwrap_or([0, 0, 0, 0]));
            let base_x = gx as u32 * scale;
            let base_y = gy as u32 * scale;
            for dy in 0..scale {
                for dx in 0..scale {
                    img.put_pixel(base_x + dx, base_y + dy, px);
                }
            }
        }
    }
    img
}

fn decode_avatar_grid_from_path(path: &Path) -> Option<AvatarGrid> {
    let reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let rgba = reader.decode().ok()?.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return None;
    }

    let (src_x, src_y, src_w, src_h) = if w > h * 2 || h > w * 2 {
        let side = w.min(h);
        ((w - side) / 2, (h - side) / 2, side, side)
    } else {
        (0, 0, w, h)
    };

    let mut grid: AvatarGrid = [[None; AVATAR_COLS]; AVATAR_PX_ROWS];
    for (gy, row_out) in grid.iter_mut().enumerate() {
        let y0 = src_y + ((gy as u32 * src_h) / AVATAR_PX_ROWS as u32).min(src_h - 1);
        let y1 = src_y
            + (((gy as u32 + 1) * src_h) / AVATAR_PX_ROWS as u32)
                .max(y0 - src_y + 1)
                .min(src_h);

        for (gx, cell_out) in row_out.iter_mut().enumerate() {
            let x0 = src_x + ((gx as u32 * src_w) / AVATAR_COLS as u32).min(src_w - 1);
            let x1 = src_x
                + (((gx as u32 + 1) * src_w) / AVATAR_COLS as u32)
                    .max(x0 - src_x + 1)
                    .min(src_w);

            let mut count = 0u64;
            let mut total_a = 0u64;
            let mut sum_r = 0u64;
            let mut sum_g = 0u64;
            let mut sum_b = 0u64;

            for py in y0..y1 {
                for px in x0..x1 {
                    let [r, g, b, a] = rgba.get_pixel(px, py).0;
                    let a64 = a as u64;
                    count += 1;
                    total_a += a64;
                    sum_r += r as u64 * a64;
                    sum_g += g as u64 * a64;
                    sum_b += b as u64 * a64;
                }
            }

            if count == 0 || total_a == 0 {
                *cell_out = None;
                continue;
            }

            let mean_a = total_a / count;
            if mean_a < 48 {
                *cell_out = None;
            } else {
                *cell_out = Some([
                    (sum_r / total_a) as u8,
                    (sum_g / total_a) as u8,
                    (sum_b / total_a) as u8,
                    mean_a as u8,
                ]);
            }
        }
    }

    Some(grid)
}

fn blend_onto_bg(rgba: [u8; 4], bg: (u8, u8, u8)) -> Color {
    let a = rgba[3] as u32;
    if a >= 255 {
        return Color::Rgb(rgba[0], rgba[1], rgba[2]);
    }
    let inv = 255 - a;
    let r = ((rgba[0] as u32 * a + bg.0 as u32 * inv + 127) / 255) as u8;
    let g = ((rgba[1] as u32 * a + bg.1 as u32 * inv + 127) / 255) as u8;
    let b = ((rgba[2] as u32 * a + bg.2 as u32 * inv + 127) / 255) as u8;
    Color::Rgb(r, g, b)
}

fn render_half_block_row(
    top_row: &[Option<[u8; 4]>; AVATAR_COLS],
    bot_row: &[Option<[u8; 4]>; AVATAR_COLS],
    bg_rgb: (u8, u8, u8),
    canvas_bg: Color,
    transparent_canvas: bool,
) -> Vec<Span<'static>> {
    let lead = if transparent_canvas {
        Span::raw(" ")
    } else {
        Span::styled(" ", Style::default().bg(canvas_bg))
    };
    let mut spans = vec![lead];
    let bg_opt = (!transparent_canvas).then_some(canvas_bg);
    for x in 0..AVATAR_COLS {
        let top = top_row[x].map(|px| blend_onto_bg(px, bg_rgb));
        let bot = bot_row[x].map(|px| blend_onto_bg(px, bg_rgb));
        let (ch, mut st) = match (top, bot) {
            (None, None) => (" ", Style::default()),
            (Some(t), None) => ("▀", Style::default().fg(t)),
            (None, Some(b)) => ("▄", Style::default().fg(b)),
            (Some(t), Some(b)) if t == b => ("█", Style::default().fg(t).bg(t)),
            (Some(t), Some(b)) => ("▀", Style::default().fg(t).bg(b)),
        };
        if matches!((top, bot), (None, None) | (Some(_), None) | (None, Some(_)))
            && let Some(bg) = bg_opt
        {
            st = st.bg(bg);
        }
        spans.push(Span::styled(ch, st));
    }
    spans
}

#[cfg_attr(not(test), allow(dead_code))]
fn grid_to_spans(grid: &AvatarGrid, canvas_bg: Color) -> [Vec<Span<'static>>; AVATAR_TERM_ROWS] {
    let bg_rgb = match canvas_bg {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => (24, 23, 22),
    };

    std::array::from_fn(|band| {
        render_half_block_row(
            &grid[band * 2],
            &grid[band * 2 + 1],
            bg_rgb,
            canvas_bg,
            false,
        )
    })
}

fn grid_to_centered_spans(
    grid: &AvatarGrid,
    canvas_bg: Color,
    transparent_canvas: bool,
) -> [Vec<Span<'static>>; AVATAR_CENTERED_ROWS] {
    let bg_rgb = match canvas_bg {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => (24, 23, 22),
    };
    let empty_row: [Option<[u8; 4]>; AVATAR_COLS] = [None; AVATAR_COLS];
    [
        render_half_block_row(&empty_row, &grid[0], bg_rgb, canvas_bg, transparent_canvas),
        render_half_block_row(&grid[1], &grid[2], bg_rgb, canvas_bg, transparent_canvas),
        render_half_block_row(&grid[3], &empty_row, bg_rgb, canvas_bg, transparent_canvas),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::text::Line;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn default_avatars_materialize_and_custom_png_decodes_to_compact_two_rows() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!(
            "ratatui_anticli_avatar_test_{}_{}",
            std::process::id(),
            unique
        ));
        ensure_default_avatars_in(&tmp);

        for stem in ["user.png", "antigravity.png", "system.png"] {
            assert!(tmp.join(stem).is_file(), "missing default avatar {stem}");
        }

        let bg = Color::Rgb(24, 23, 22);
        let default_rows = load_avatar_rows_from_dir(&tmp, MessageRole::User, bg);
        assert_eq!(default_rows.len(), 2);
        assert_eq!(Line::from(default_rows[0].clone()).width(), 6);
        assert_eq!(Line::from(default_rows[1].clone()).width(), 6);

        // Overwrite user.png with a custom 10x8 image: top half pure green, bottom half pure blue
        let mut custom = RgbaImage::new(10, 8);
        for y in 0..8 {
            for x in 0..10 {
                let px = if y < 4 {
                    Rgba([0, 255, 0, 255])
                } else {
                    Rgba([0, 0, 255, 255])
                };
                custom.put_pixel(x, y, px);
            }
        }
        custom.save(tmp.join("user.png")).expect("save custom png");

        let custom_rows = load_avatar_rows_from_dir(&tmp, MessageRole::User, bg);
        assert_eq!(custom_rows.len(), 2);
        assert_eq!(Line::from(custom_rows[0].clone()).width(), 6);
        assert_eq!(Line::from(custom_rows[1].clone()).width(), 6);
        // Row 0 has top-half green & bottom-half green (`█`, fg=green)
        assert_eq!(custom_rows[0][1].content.as_ref(), "█");
        assert_eq!(custom_rows[0][1].style.fg, Some(Color::Rgb(0, 255, 0)));
        // Row 1 has top-half blue & bottom-half blue (`█`, fg=blue)
        assert_eq!(custom_rows[1][1].content.as_ref(), "█");
        assert_eq!(custom_rows[1][1].style.fg, Some(Color::Rgb(0, 0, 255)));

        // Also test split green/blue within the same terminal row (top 2 px green, bottom 6 px blue)
        let mut split = RgbaImage::new(10, 8);
        for y in 0..8 {
            for x in 0..10 {
                let px = if y < 2 {
                    Rgba([0, 255, 0, 255])
                } else {
                    Rgba([0, 0, 255, 255])
                };
                split.put_pixel(x, y, px);
            }
        }
        split.save(tmp.join("user.png")).expect("save split png");
        let split_rows = load_avatar_rows_from_dir(&tmp, MessageRole::User, bg);
        assert_eq!(split_rows[0][1].content.as_ref(), "▀");
        assert_eq!(split_rows[0][1].style.fg, Some(Color::Rgb(0, 255, 0)));
        assert_eq!(split_rows[0][1].style.bg, Some(Color::Rgb(0, 0, 255)));

        // Verify 3-row centered alignment keeps the sprite half-rows vertically symmetric around row 1
        let two_row = role_pixel_avatar(MessageRole::User, bg);
        assert_eq!(two_row.len(), AVATAR_TERM_ROWS);
        let centered = role_pixel_avatar_centered(MessageRole::User, bg);
        assert_eq!(centered.len(), AVATAR_CENTERED_ROWS);
        assert_eq!(centered[0][2].content.as_ref(), "▄");
        assert!(matches!(centered[1][2].content.as_ref(), "▀" | "▄" | "█"));
        assert_eq!(centered[2][2].content.as_ref(), "▀");

        let _ = fs::remove_dir_all(&tmp);
    }
}
