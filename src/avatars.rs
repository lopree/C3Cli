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

static AVATAR_CACHE: OnceLock<Mutex<[Option<CachedAvatar>; 3]>> = OnceLock::new();

fn role_meta(role: MessageRole) -> (usize, &'static str) {
    match role {
        MessageRole::User => (0, "user"),
        MessageRole::Assistant => (1, "antigravity"),
        MessageRole::System => (2, "system"),
    }
}

pub fn avatar_assets_dir() -> PathBuf {
    if let Some(custom) = std::env::var_os("RATATUI_ANTICLI_AVATAR_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(custom);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(ed) = exe.parent()
    {
        let beside = ed.join("assets/avatars");
        if beside.is_dir() {
            return beside;
        }
        if let Some(root) = ed.parent().and_then(Path::parent)
            && (root.join("Cargo.toml").is_file() || root.join("assets").is_dir())
        {
            return root.join("assets/avatars");
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/avatars")
}

pub fn find_role_avatar_path(dir: &Path, role: MessageRole) -> Option<PathBuf> {
    let (_, stem) = role_meta(role);
    EXTENSIONS
        .iter()
        .map(|ext| dir.join(format!("{stem}.{ext}")))
        .find(|p| p.is_file())
}

pub fn ensure_default_avatars_in(dir: &Path) {
    if fs::create_dir_all(dir).is_ok() {
        for role in [
            MessageRole::User,
            MessageRole::Assistant,
            MessageRole::System,
        ] {
            if find_role_avatar_path(dir, role).is_none() {
                let _ = grid_to_scaled_rgba_image(&builtin_grid(role), DEFAULT_PNG_SCALE)
                    .save(dir.join(format!("{}.png", role_meta(role).1)));
            }
        }
    }
}

pub fn ensure_default_avatars() {
    ensure_default_avatars_in(&avatar_assets_dir());
}

fn resolve_role_grid(role: MessageRole) -> AvatarGrid {
    let Ok(mut cache) = AVATAR_CACHE
        .get_or_init(|| Mutex::new([None, None, None]))
        .lock()
    else {
        return builtin_grid(role);
    };
    let slot = &mut cache[role_meta(role).0];
    let now = Instant::now();
    if let Some(e) = slot
        && now.duration_since(e.checked_at) < CACHE_RECHECK_INTERVAL
    {
        return e.grid;
    }
    let path = find_role_avatar_path(&avatar_assets_dir(), role);
    let (modified, len) = path
        .as_deref()
        .and_then(|p| fs::metadata(p).ok())
        .map_or((None, None), |m| (m.modified().ok(), Some(m.len())));
    if let Some(e) = slot
        && e.path == path
        && e.modified == modified
        && e.len == len
    {
        e.checked_at = now;
        return e.grid;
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

#[cfg(test)]
pub fn role_pixel_avatar(
    role: MessageRole,
    canvas_bg: Color,
) -> [Vec<Span<'static>>; AVATAR_TERM_ROWS] {
    grid_to_spans(&resolve_role_grid(role), canvas_bg)
}

#[cfg(test)]
pub fn role_pixel_avatar_centered(
    role: MessageRole,
    canvas_bg: Color,
) -> [Vec<Span<'static>>; AVATAR_CENTERED_ROWS] {
    role_pixel_avatar_centered_on(role, canvas_bg, false)
}

pub fn role_pixel_avatar_centered_on(
    role: MessageRole,
    canvas_bg: Color,
    transparent_canvas: bool,
) -> [Vec<Span<'static>>; AVATAR_CENTERED_ROWS] {
    grid_to_centered_spans(&resolve_role_grid(role), canvas_bg, transparent_canvas)
}

#[cfg(test)]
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

#[rustfmt::skip]
fn builtin_grid(role: MessageRole) -> AvatarGrid {
    const C: Option<[u8; 4]> = Some([224, 122, 88, 255]); const H: Option<[u8; 4]> = Some([168, 78, 48, 255]);
    const S: Option<[u8; 4]> = Some([246, 212, 186, 255]); const E: Option<[u8; 4]> = Some([28, 22, 20, 255]);
    const W: Option<[u8; 4]> = Some([242, 236, 226, 255]); const A: Option<[u8; 4]> = Some([246, 211, 101, 255]);
    const P: Option<[u8; 4]> = Some([222, 216, 208, 255]); const M: Option<[u8; 4]> = Some([148, 144, 156, 255]);
    const V: Option<[u8; 4]> = Some([26, 32, 46, 255]); const G: Option<[u8; 4]> = Some([110, 238, 224, 255]);
    const T: Option<[u8; 4]> = Some([217, 119, 87, 255]); const SA: Option<[u8; 4]> = Some([230, 180, 80, 255]);
    const SV: Option<[u8; 4]> = Some([28, 28, 34, 255]); const SG: Option<[u8; 4]> = Some([217, 119, 87, 255]);
    const SM: Option<[u8; 4]> = Some([140, 130, 120, 255]);
    match role {
        MessageRole::User => [[None, C, C, C, None], [H, S, S, S, H], [S, E, S, E, S], [None, C, W, C, None]],
        MessageRole::Assistant => [[None, P, A, P, None], [M, V, V, V, M], [M, G, V, G, M], [None, T, P, T, None]],
        MessageRole::System => [[None, SA, SA, SA, None], [SA, SV, SG, SV, SA], [SA, SV, SG, SV, SA], [None, SM, SM, SM, None]],
    }
}

fn grid_to_scaled_rgba_image(grid: &AvatarGrid, scale: u32) -> RgbaImage {
    let mut img = RgbaImage::new(AVATAR_COLS as u32 * scale, AVATAR_PX_ROWS as u32 * scale);
    for (gy, row) in grid.iter().enumerate() {
        for (gx, cell) in row.iter().enumerate() {
            let px = Rgba(cell.unwrap_or([0; 4]));
            for dy in 0..scale {
                for dx in 0..scale {
                    img.put_pixel(gx as u32 * scale + dx, gy as u32 * scale + dy, px);
                }
            }
        }
    }
    img
}

fn decode_avatar_grid_from_path(path: &Path) -> Option<AvatarGrid> {
    let rgba = ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?
        .to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let (sx, sy, sw, sh) = if w > h * 2 || h > w * 2 {
        let s = w.min(h);
        ((w - s) / 2, (h - s) / 2, s, s)
    } else {
        (0, 0, w, h)
    };
    let mut grid: AvatarGrid = [[None; AVATAR_COLS]; AVATAR_PX_ROWS];
    for (gy, row_out) in grid.iter_mut().enumerate() {
        let y0 = sy + ((gy as u32 * sh) / AVATAR_PX_ROWS as u32).min(sh - 1);
        let y1 = sy
            + (((gy as u32 + 1) * sh) / AVATAR_PX_ROWS as u32)
                .max(y0 - sy + 1)
                .min(sh);
        for (gx, cell_out) in row_out.iter_mut().enumerate() {
            let x0 = sx + ((gx as u32 * sw) / AVATAR_COLS as u32).min(sw - 1);
            let x1 = sx
                + (((gx as u32 + 1) * sw) / AVATAR_COLS as u32)
                    .max(x0 - sx + 1)
                    .min(sw);
            let (mut cnt, mut ta, mut sr, mut sg, mut sb) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for py in y0..y1 {
                for px in x0..x1 {
                    let [r, g, b, a] = rgba.get_pixel(px, py).0;
                    let a64 = a as u64;
                    cnt += 1;
                    ta += a64;
                    sr += r as u64 * a64;
                    sg += g as u64 * a64;
                    sb += b as u64 * a64;
                }
            }
            if cnt > 0 && ta > 0 && ta / cnt >= 48 {
                *cell_out = Some([
                    (sr / ta) as u8,
                    (sg / ta) as u8,
                    (sb / ta) as u8,
                    (ta / cnt) as u8,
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
    let ch = |c: u8, b: u8| ((c as u32 * a + b as u32 * inv + 127) / 255) as u8;
    Color::Rgb(ch(rgba[0], bg.0), ch(rgba[1], bg.1), ch(rgba[2], bg.2))
}

fn bg_rgb(canvas_bg: Color) -> (u8, u8, u8) {
    match canvas_bg {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => (24, 23, 22),
    }
}

fn render_half_block_row(
    top_row: &[Option<[u8; 4]>; AVATAR_COLS],
    bot_row: &[Option<[u8; 4]>; AVATAR_COLS],
    bg: (u8, u8, u8),
    canvas_bg: Color,
    transparent: bool,
) -> Vec<Span<'static>> {
    let mut spans = vec![if transparent {
        Span::raw(" ")
    } else {
        Span::styled(" ", Style::default().bg(canvas_bg))
    }];
    let bg_opt = (!transparent).then_some(canvas_bg);
    for x in 0..AVATAR_COLS {
        let (top, bot) = (
            top_row[x].map(|p| blend_onto_bg(p, bg)),
            bot_row[x].map(|p| blend_onto_bg(p, bg)),
        );
        let (ch, mut st) = match (top, bot) {
            (None, None) => (" ", Style::default()),
            (Some(t), None) => ("▀", Style::default().fg(t)),
            (None, Some(b)) => ("▄", Style::default().fg(b)),
            (Some(t), Some(b)) if t == b => ("█", Style::default().fg(t).bg(t)),
            (Some(t), Some(b)) => ("▀", Style::default().fg(t).bg(b)),
        };
        if matches!((top, bot), (None, None) | (Some(_), None) | (None, Some(_)))
            && let Some(c) = bg_opt
        {
            st = st.bg(c);
        }
        spans.push(Span::styled(ch, st));
    }
    spans
}

#[cfg(test)]
fn grid_to_spans(grid: &AvatarGrid, canvas_bg: Color) -> [Vec<Span<'static>>; AVATAR_TERM_ROWS] {
    let rgb = bg_rgb(canvas_bg);
    std::array::from_fn(|b| {
        render_half_block_row(&grid[b * 2], &grid[b * 2 + 1], rgb, canvas_bg, false)
    })
}

fn grid_to_centered_spans(
    grid: &AvatarGrid,
    canvas_bg: Color,
    transparent: bool,
) -> [Vec<Span<'static>>; AVATAR_CENTERED_ROWS] {
    let rgb = bg_rgb(canvas_bg);
    let empty = [None; AVATAR_COLS];
    [
        render_half_block_row(&empty, &grid[0], rgb, canvas_bg, transparent),
        render_half_block_row(&grid[1], &grid[2], rgb, canvas_bg, transparent),
        render_half_block_row(&grid[3], &empty, rgb, canvas_bg, transparent),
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
