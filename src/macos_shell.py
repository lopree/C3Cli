#!/usr/bin/env python3
"""Apple macOS-inspired frameless continuous-squircle Wayland host for RatatuiAntiCli."""

from __future__ import annotations

import argparse
import ctypes
import json
import math
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile

import cairo
import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("Pango", "1.0")
gi.require_version("Vte", "2.91")

from gi.repository import Gdk, GLib, Gtk, Pango, Vte

PADDING = 8
CORNER_RADIUS = 12.0
CORNER_GRAB = 18
SUPER_EXP = 4.5

BG_HEX = "#181716"
FG_HEX = "#F0EBE1"
BG_RGB = (24 / 255.0, 23 / 255.0, 22 / 255.0)
SYSTEM_FONT_FAMILY = "system"
DEFAULT_FONT_FAMILY = SYSTEM_FONT_FAMILY
DEFAULT_FONT_SIZE = 10

_SYSTEM_MONO_CACHE: str | None = None


def parse_kdeglobals_fixed_font(content: str) -> str | None:
    in_general = False
    for raw_line in content.splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#") or line.startswith(";"):
            continue
        if line.startswith("[") and line.endswith("]"):
            in_general = line.lower() == "[general]"
            continue
        if in_general and "=" in line:
            k, v = line.split("=", 1)
            if k.strip().lower() == "fixed":
                fam = v.split(",", 1)[0].strip().strip("'\"")
                if fam:
                    return fam
    return None


def parse_gsettings_monospace_font(raw: str) -> str | None:
    cleaned = raw.strip().strip("'\"").strip()
    if not cleaned:
        return None
    parts = cleaned.split()
    if len(parts) >= 2:
        try:
            float(parts[-1])
            parts.pop()
        except ValueError:
            pass
    fam = " ".join(parts).strip()
    return fam or None


def detect_system_mono_font() -> str:
    global _SYSTEM_MONO_CACHE
    if _SYSTEM_MONO_CACHE is not None:
        return _SYSTEM_MONO_CACHE

    # 1. KDE ~/.config/kdeglobals [General] fixed=
    try:
        kde_path = Path.home() / ".config" / "kdeglobals"
        if kde_path.is_file():
            fam = parse_kdeglobals_fixed_font(kde_path.read_text(encoding="utf-8", errors="replace"))
            if fam:
                _SYSTEM_MONO_CACHE = fam
                return fam
    except Exception:
        pass

    # 2. GNOME gsettings monospace-font-name
    try:
        res = subprocess.run(
            ["gsettings", "get", "org.gnome.desktop.interface", "monospace-font-name"],
            capture_output=True,
            text=True,
            timeout=2,
            check=False,
        )
        if res.returncode == 0:
            fam = parse_gsettings_monospace_font(res.stdout)
            if fam:
                _SYSTEM_MONO_CACHE = fam
                return fam
    except Exception:
        pass

    # 3. fc-match -f '%{family[0]}\n' monospace
    try:
        res = subprocess.run(
            ["fc-match", "-f", "%{family[0]}\n", "monospace"],
            capture_output=True,
            text=True,
            timeout=2,
            check=False,
        )
        if res.returncode == 0:
            for line in res.stdout.splitlines():
                fam = line.strip()
                if fam:
                    _SYSTEM_MONO_CACHE = fam
                    return fam
    except Exception:
        pass

    _SYSTEM_MONO_CACHE = "monospace"
    return _SYSTEM_MONO_CACHE


def normalize_font_family(font: str) -> str:
    t = (font or "").strip()
    if not t or t.lower() in (SYSTEM_FONT_FAMILY, "monospace"):
        return SYSTEM_FONT_FAMILY
    return t


def resolve_effective_font_family(font: str) -> str:
    norm = normalize_font_family(font)
    if norm == SYSTEM_FONT_FAMILY:
        return detect_system_mono_font()
    return norm


def ui_settings_path() -> Path:
    override = os.environ.get("AGY_CONFIG_DIR")
    if override:
        return Path(override) / "ui_settings.json"
    return Path.home() / ".gemini" / "antigravity-cli" / "ui_settings.json"


def hex_to_rgb_unit(
    hex_str: str, fallback: tuple[float, float, float] = BG_RGB
) -> tuple[float, float, float]:
    s = (hex_str or "").strip().lstrip("#")
    if len(s) != 6:
        return fallback
    try:
        r = int(s[0:2], 16) / 255.0
        g = int(s[2:4], 16) / 255.0
        b = int(s[4:6], 16) / 255.0
        return (r, g, b)
    except ValueError:
        return fallback


def default_ui_settings() -> dict:
    return {
        "theme_id": "claude_dark",
        "bg_hex": BG_HEX,
        "fg_hex": FG_HEX,
        "is_light": False,
        "font_family": DEFAULT_FONT_FAMILY,
        "font_size": DEFAULT_FONT_SIZE,
    }


def load_ui_settings_dict() -> dict:
    cfg = default_ui_settings()
    path = ui_settings_path()
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
        if not isinstance(raw, dict):
            return cfg
    except Exception:
        return cfg

    bg_hex = str(raw.get("bg_hex") or "").strip()
    fg_hex = str(raw.get("fg_hex") or "").strip()
    if len(bg_hex.lstrip("#")) == 6:
        cfg["bg_hex"] = bg_hex if bg_hex.startswith("#") else f"#{bg_hex}"
    if len(fg_hex.lstrip("#")) == 6:
        cfg["fg_hex"] = fg_hex if fg_hex.startswith("#") else f"#{fg_hex}"
    if isinstance(raw.get("is_light"), bool):
        cfg["is_light"] = raw["is_light"]
    font = str(raw.get("font_family") or "").strip()
    cfg["font_family"] = normalize_font_family(font)
    sz = raw.get("font_size")
    if isinstance(sz, (int, float)) and 8 <= int(sz) <= 20:
        cfg["font_size"] = int(sz)
    if isinstance(raw.get("theme_id"), str) and raw["theme_id"].strip():
        cfg["theme_id"] = raw["theme_id"].strip()
    return cfg


def parse_hex_rgba(hex_str: str) -> Gdk.RGBA:
    rgba = Gdk.RGBA()
    rgba.parse(hex_str)
    return rgba


def add_rounded_rect_path(
    cr: cairo.Context,
    x: float,
    y: float,
    w: float,
    h: float,
    radius: float,
) -> None:
    """Traces a true circular-arc rounded rectangle."""
    r = min(radius, w / 2.0, h / 2.0)
    if r <= 0.5:
        cr.rectangle(x, y, w, h)
        return
    cr.new_sub_path()
    cr.arc(x + w - r, y + r, r, -math.pi / 2.0, 0.0)
    cr.arc(x + w - r, y + h - r, r, 0.0, math.pi / 2.0)
    cr.arc(x + r, y + h - r, r, math.pi / 2.0, math.pi)
    cr.arc(x + r, y + r, r, math.pi, 1.5 * math.pi)
    cr.close_path()


def round_modal_card_plate(
    cr: cairo.Context,
    vx: float,
    vy: float,
    cw: float,
    ch: float,
    modal_cfg: dict,
) -> None:
    """Turns the centered TUI modal's sharp cell-aligned bg_panel rectangle into a smooth rounded card."""
    cols = int(modal_cfg.get("cols") or 0)
    rows = int(modal_cfg.get("rows") or 0)
    if cols <= 2 or rows <= 2 or cw <= 0 or ch <= 0:
        return

    col = int(modal_cfg.get("col") or 0)
    row = int(modal_cfg.get("row") or 0)
    panel_rgb = modal_cfg.get("panel_rgb") or BG_RGB
    scrim_rgb = modal_cfg.get("scrim_rgb") or BG_RGB
    border_rgb = modal_cfg.get("border_rgb") or panel_rgb

    mx = vx + col * cw
    my = vy + row * ch
    mw = cols * cw
    mh = rows * ch

    pad_x = max(4.0, round(cw * 0.45))
    pad_y = max(2.0, round(ch * 0.12))
    cx0 = mx - pad_x
    cy0 = my - pad_y
    cw_box = mw + 2.0 * pad_x
    ch_box = mh + 2.0 * pad_y
    r = min(18.0, max(12.0, ch * 0.90), cw_box * 0.25, ch_box * 0.25)

    cr.set_antialias(cairo.ANTIALIAS_BEST)

    # Pass 1: extend smooth rounded bg_panel margin around VTE modal cell box without covering inner text
    cr.save()
    cr.new_path()
    add_rounded_rect_path(cr, cx0, cy0, cw_box, ch_box, r)
    cr.rectangle(mx, my, mw, mh)
    cr.set_fill_rule(cairo.FillRule.EVEN_ODD)
    cr.set_source_rgba(panel_rgb[0], panel_rgb[1], panel_rgb[2], 1.0)
    cr.fill()
    cr.restore()

    # Pass 2: mask off the 4 sharp 90° VTE bg_panel cell corners outside the circular arc with scrim_rgb
    cr.save()
    cr.new_path()
    cr.rectangle(mx, my, mw, mh)
    add_rounded_rect_path(cr, cx0, cy0, cw_box, ch_box, r)
    cr.set_fill_rule(cairo.FillRule.EVEN_ODD)
    cr.set_source_rgba(scrim_rgb[0], scrim_rgb[1], scrim_rgb[2], 1.0)
    cr.fill()
    cr.restore()

    # Pass 3: crisp 1px outer rounded card keyline matching active theme border
    cr.save()
    add_rounded_rect_path(cr, cx0 + 0.5, cy0 + 0.5, cw_box - 1.0, ch_box - 1.0, max(1.0, r - 0.5))
    cr.set_source_rgba(border_rgb[0], border_rgb[1], border_rgb[2], 0.52)
    cr.set_line_width(1.0)
    cr.stroke()
    cr.restore()


def add_squircle_path(
    cr: cairo.Context,
    x: float,
    y: float,
    w: float,
    h: float,
    radius: float,
    steps: int = 28,
) -> None:
    """Traces an Apple-style continuous superellipse (|u|^4.5 + |v|^4.5 = 1) rounded rect."""
    a = min(radius * 1.28, w / 2.0, h / 2.0)
    if a <= 0.5:
        cr.rectangle(x, y, w, h)
        return

    inv_exp = 2.0 / SUPER_EXP

    def quarter(cx: float, cy: float, sx: float, sy: float, reverse: bool):
        pts = []
        for i in range(steps + 1):
            t = (math.pi / 2.0) * (i / steps)
            cu = abs(math.cos(t)) ** inv_exp
            sv = abs(math.sin(t)) ** inv_exp
            pts.append((cx + sx * a * cu, cy + sy * a * sv))
        if reverse:
            pts.reverse()
        return pts

    pts = []
    # Top-right: from top tangent -> right tangent
    pts.extend(quarter(x + w - a, y + a, 1.0, -1.0, reverse=True))
    # Bottom-right: from right tangent -> bottom tangent
    pts.extend(quarter(x + w - a, y + h - a, 1.0, 1.0, reverse=False))
    # Bottom-left: from bottom tangent -> left tangent
    pts.extend(quarter(x + a, y + h - a, -1.0, 1.0, reverse=True))
    # Top-left: from left tangent -> top tangent
    pts.extend(quarter(x + a, y + a, -1.0, -1.0, reverse=False))

    cr.new_sub_path()
    cr.move_to(pts[0][0], pts[0][1])
    for px, py in pts[1:]:
        cr.line_to(px, py)
    cr.close_path()


def draw_apple_window_frame(
    cr: cairo.Context,
    w: float,
    h: float,
    is_active: bool = True,
    bg_rgb: tuple[float, float, float] = BG_RGB,
    is_light: bool = False,
    aged_paper: bool = False,
) -> None:
    """Renders transparent outer corners + dynamic Claude theme squircle + Apple optical bezel."""
    cr.set_antialias(cairo.ANTIALIAS_BEST)

    # Clear entire Wayland surface to full alpha transparency outside the squircle
    cr.save()
    cr.set_operator(cairo.OPERATOR_SOURCE)
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0)
    cr.paint()
    cr.restore()

    if w < 16 or h < 16:
        return

    # 1. Base solid canvas matching active Ratatui Theme::bg_base
    cr.save()
    add_squircle_path(cr, 0.5, 0.5, w - 1.0, h - 1.0, CORNER_RADIUS)
    cr.set_source_rgba(bg_rgb[0], bg_rgb[1], bg_rgb[2], 1.0)
    cr.fill_preserve()

    # Subtle 7px top-bezel studio sheen (+ oxidized bezel vignette for aged parchment) clipped to squircle
    cr.clip()
    if aged_paper:
        cx, cy = w * 0.5, h * 0.5
        r0 = min(w, h) * 0.35
        r1 = max(r0 + 1.0, math.hypot(cx, cy))
        vignette = cairo.RadialGradient(cx, cy, r0, cx, cy, r1)
        vignette.add_color_stop_rgba(0.0, 178.0 / 255.0, 152.0 / 255.0, 112.0 / 255.0, 0.0)
        vignette.add_color_stop_rgba(1.0, 178.0 / 255.0, 152.0 / 255.0, 112.0 / 255.0, 0.38)
        cr.set_source(vignette)
        cr.rectangle(0.0, 0.0, w, h)
        cr.fill()
    sheen = cairo.LinearGradient(0.0, 1.0, 0.0, float(PADDING))
    if is_light:
        sheen.add_color_stop_rgba(
            0.0, 250.0 / 255.0, 250.0 / 255.0, 248.0 / 255.0, 0.22 if is_active else 0.12
        )
        sheen.add_color_stop_rgba(1.0, 250.0 / 255.0, 250.0 / 255.0, 248.0 / 255.0, 0.0)
    else:
        sheen.add_color_stop_rgba(0.0, 1.0, 0.973, 0.941, 0.032 if is_active else 0.016)
        sheen.add_color_stop_rgba(1.0, 1.0, 0.973, 0.941, 0.0)
    cr.set_source(sheen)
    cr.rectangle(0.0, 0.0, w, float(PADDING))
    cr.fill()
    cr.restore()

    # 2. Outer 1px crisp keyline for clean edge separation (dark obsidian vs neutral light stone)
    cr.save()
    add_squircle_path(cr, 0.5, 0.5, w - 1.0, h - 1.0, CORNER_RADIUS)
    if is_light:
        cr.set_source_rgba(48 / 255.0, 54 / 255.0, 60 / 255.0, 0.26 if is_active else 0.15)
    else:
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.82)
    cr.set_line_width(1.0)
    cr.stroke()
    cr.restore()

    # 3. Inner 1px directional specular rim highlight (active vs dimmed unfocused)
    cr.save()
    add_squircle_path(
        cr, 1.5, 1.5, w - 3.0, h - 3.0, max(1.0, CORNER_RADIUS - 1.0)
    )
    scale = 1.0 if is_active else 0.55
    rim = cairo.LinearGradient(0.0, 1.5, 0.0, h - 1.5)
    if is_light:
        rim.add_color_stop_rgba(0.00, 250.0 / 255.0, 250.0 / 255.0, 248.0 / 255.0, 0.44 * scale)
        rim.add_color_stop_rgba(0.15, 250.0 / 255.0, 250.0 / 255.0, 248.0 / 255.0, 0.24 * scale)
        rim.add_color_stop_rgba(1.00, 250.0 / 255.0, 250.0 / 255.0, 248.0 / 255.0, 0.12 * scale)
    else:
        rim.add_color_stop_rgba(0.00, 1.0, 249.0 / 255.0, 242.0 / 255.0, 0.10 * scale)
        rim.add_color_stop_rgba(0.08, 1.0, 249.0 / 255.0, 242.0 / 255.0, 0.055 * scale)
        rim.add_color_stop_rgba(0.45, 1.0, 249.0 / 255.0, 242.0 / 255.0, 0.03 * scale)
        rim.add_color_stop_rgba(1.00, 1.0, 249.0 / 255.0, 242.0 / 255.0, 0.02 * scale)
    cr.set_source(rim)
    cr.set_line_width(1.0)
    cr.stroke()
    cr.restore()


def detect_resize_edge(
    w: int, h: int, x: float, y: float
) -> tuple[Gdk.WindowEdge, str] | None:
    if w <= 0 or h <= 0:
        return None
    left = x < PADDING
    right = x >= w - PADDING
    top = y < PADDING
    bottom = y >= h - PADDING

    if not (left or right or top or bottom):
        return None

    near_left = x < CORNER_GRAB
    near_right = x >= w - CORNER_GRAB
    near_top = y < CORNER_GRAB
    near_bottom = y >= h - CORNER_GRAB

    if (top or left) and near_top and near_left:
        return (Gdk.WindowEdge.NORTH_WEST, "nwse-resize")
    if (top or right) and near_top and near_right:
        return (Gdk.WindowEdge.NORTH_EAST, "nesw-resize")
    if (bottom or left) and near_bottom and near_left:
        return (Gdk.WindowEdge.SOUTH_WEST, "nesw-resize")
    if (bottom or right) and near_bottom and near_right:
        return (Gdk.WindowEdge.SOUTH_EAST, "nwse-resize")
    if top:
        return (Gdk.WindowEdge.NORTH, "ns-resize")
    if bottom:
        return (Gdk.WindowEdge.SOUTH, "ns-resize")
    if left:
        return (Gdk.WindowEdge.WEST, "ew-resize")
    return (Gdk.WindowEdge.EAST, "ew-resize")


def configure_rgba_visual(win: Gtk.Window, *_args) -> None:
    screen = win.get_screen()
    if screen is not None:
        visual = screen.get_rgba_visual()
        if visual is not None and screen.is_composited():
            win.set_visual(visual)


_LIBGOBJECT: ctypes.CDLL | None = None
_LIBGDK: ctypes.CDLL | None = None


def announce_wayland_frameless_csd(win: Gtk.Window) -> bool:
    """Ask KWin/Wayland compositor for CSD mode on an undecorated GTK3 window so no SSD border is drawn."""
    global _LIBGOBJECT, _LIBGDK
    gdk_win = win.get_window()
    if gdk_win is None:
        return False

    gdk_win.set_decorations(Gdk.WMDecoration(0))
    try:
        gdk_win.set_shadow_width(0, 0, 0, 0)
    except Exception:
        pass

    try:
        if _LIBGOBJECT is None:
            _LIBGOBJECT = ctypes.CDLL("libgobject-2.0.so.0")
            _LIBGOBJECT.g_type_name_from_instance.argtypes = [ctypes.c_void_p]
            _LIBGOBJECT.g_type_name_from_instance.restype = ctypes.c_char_p
        win_ptr = hash(gdk_win)
        gtype_name = _LIBGOBJECT.g_type_name_from_instance(win_ptr)
        if gtype_name != b"GdkWaylandWindow":
            return False

        if _LIBGDK is None:
            _LIBGDK = ctypes.CDLL("libgdk-3.so.0")
            _LIBGDK.gdk_wayland_window_announce_csd.argtypes = [ctypes.c_void_p]
            _LIBGDK.gdk_wayland_window_announce_csd.restype = None
        _LIBGDK.gdk_wayland_window_announce_csd(win_ptr)
        return True
    except Exception:
        return False


def build_window(
    cols: int, rows: int, initial_ui: dict | None = None
) -> tuple[Gtk.Window, Vte.Terminal]:
    cfg = initial_ui or default_ui_settings()
    GLib.set_prgname("RatatuiAntiCli")
    GLib.set_application_name("AntiGravity")

    ui_state = {
        "theme_id": str(cfg.get("theme_id") or "claude_dark"),
        "bg_hex": cfg["bg_hex"],
        "fg_hex": cfg["fg_hex"],
        "bg_rgb": hex_to_rgb_unit(cfg["bg_hex"]),
        "is_light": bool(cfg.get("is_light", False)),
        "font_family": normalize_font_family(str(cfg.get("font_family") or DEFAULT_FONT_FAMILY)),
        "font_size": int(cfg.get("font_size") or DEFAULT_FONT_SIZE),
    }

    settings = Gtk.Settings.get_default()
    if settings is not None:
        settings.set_property("gtk-application-prefer-dark-theme", not ui_state["is_light"])

    css = Gtk.CssProvider()
    css.load_from_data(
        b"""
        #ratatui-host-win, #ratatui-host-win.background,
        #ratatui-host-win.csd, #ratatui-host-win.solid-csd,
        #ratatui-host-win decoration, #ratatui-host-win decoration:backdrop,
        #ratatui-host-win box, #ratatui-host-win vte-terminal {
            background: transparent;
            background-color: transparent;
            background-image: none;
            border: none;
            border-width: 0;
            border-style: none;
            border-radius: 0;
            outline: none;
            box-shadow: none;
            margin: 0;
            padding: 0;
        }
        """
    )
    if Gdk.Screen.get_default() is not None:
        Gtk.StyleContext.add_provider_for_screen(
            Gdk.Screen.get_default(), css, Gtk.STYLE_PROVIDER_PRIORITY_USER + 100
        )

    win = Gtk.Window(type=Gtk.WindowType.TOPLEVEL)
    win.set_name("ratatui-host-win")
    win.set_title("AntiGravity")
    win.set_role("RatatuiAntiCli")
    win.set_icon_name("antigravity")
    for _icon_cand in (
        Path.home() / ".local" / "share" / "ratatui-anticli" / "assets" / "icon.png",
        Path.home() / ".local" / "share" / "icons" / "hicolor" / "256x256" / "apps" / "antigravity.png",
    ):
        if _icon_cand.is_file():
            try:
                win.set_icon_from_file(str(_icon_cand))
                break
            except Exception:
                pass
    win.set_decorated(False)
    win.set_app_paintable(True)
    win.set_resizable(True)
    configure_rgba_visual(win)
    win.connect("screen-changed", configure_rgba_visual)
    win.connect("realize", lambda w: announce_wayland_frameless_csd(w))
    win.connect("map", lambda w: announce_wayland_frameless_csd(w))
    win.connect("notify::is-active", lambda *_: win.queue_draw())

    win.add_events(
        Gdk.EventMask.POINTER_MOTION_MASK
        | Gdk.EventMask.BUTTON_PRESS_MASK
        | Gdk.EventMask.LEAVE_NOTIFY_MASK
        | Gdk.EventMask.ENTER_NOTIFY_MASK
    )

    vte = Vte.Terminal()
    eff_font = resolve_effective_font_family(ui_state["font_family"])
    vte.set_font(
        Pango.FontDescription.from_string(f"{eff_font} {ui_state['font_size']}")
    )
    vte.set_bold_is_bright(False)
    vte.set_audible_bell(False)
    vte.set_mouse_autohide(False)
    vte.set_scrollback_lines(0)
    vte.set_cursor_shape(Vte.CursorShape.UNDERLINE)
    vte.set_cursor_blink_mode(Vte.CursorBlinkMode.OFF)
    vte.set_colors(
        parse_hex_rgba(ui_state["fg_hex"]),
        parse_hex_rgba(ui_state["bg_hex"]),
        None,
    )
    vte.set_size(cols, rows)

    cell_w = max(4, int(vte.get_char_width()))
    cell_h = max(8, int(vte.get_char_height()))
    win.set_default_size(cols * cell_w + 2 * PADDING, rows * cell_h + 2 * PADDING)

    container = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0)
    container.set_hexpand(True)
    container.set_vexpand(True)
    container.set_size_request(min(80 * cell_w, 640), min(24 * cell_h, 360))
    container.set_margin_start(PADDING)
    container.set_margin_end(PADDING)
    container.set_margin_top(PADDING)
    container.set_margin_bottom(PADDING)
    container.pack_start(vte, True, True, 0)
    win.add(container)

    def apply_ui_settings(new_cfg: dict) -> None:
        new_theme = str(new_cfg.get("theme_id") or ui_state["theme_id"]).strip()
        new_bg = str(new_cfg.get("bg_hex") or BG_HEX)
        new_fg = str(new_cfg.get("fg_hex") or FG_HEX)
        new_light = bool(new_cfg.get("is_light", False))
        new_fam = normalize_font_family(str(new_cfg.get("font_family") or DEFAULT_FONT_FAMILY))
        new_size = int(new_cfg.get("font_size") or DEFAULT_FONT_SIZE)

        changed = False
        if (new_fam, new_size) != (ui_state["font_family"], ui_state["font_size"]):
            ui_state["font_family"] = new_fam
            ui_state["font_size"] = new_size
            eff_fam = resolve_effective_font_family(new_fam)
            vte.set_font(Pango.FontDescription.from_string(f"{eff_fam} {new_size}"))
            changed = True
        if (new_bg, new_fg, new_light, new_theme) != (
            ui_state["bg_hex"],
            ui_state["fg_hex"],
            ui_state["is_light"],
            ui_state["theme_id"],
        ):
            ui_state["theme_id"] = new_theme
            ui_state["bg_hex"] = new_bg
            ui_state["fg_hex"] = new_fg
            ui_state["bg_rgb"] = hex_to_rgb_unit(new_bg)
            ui_state["is_light"] = new_light
            vte.set_colors(parse_hex_rgba(new_fg), parse_hex_rgba(new_bg), None)
            if settings is not None:
                settings.set_property("gtk-application-prefer-dark-theme", not new_light)
            changed = True
        if changed:
            win.queue_draw()

    win._apply_ui_settings = apply_ui_settings  # type: ignore[attr-defined]

    modal_state = {
        "active": False,
        "col": 0,
        "row": 0,
        "cols": 0,
        "rows": 0,
        "panel_hex": ui_state["bg_hex"],
        "scrim_hex": ui_state["bg_hex"],
        "border_hex": ui_state["fg_hex"],
        "panel_rgb": ui_state["bg_rgb"],
        "scrim_rgb": ui_state["bg_rgb"],
        "border_rgb": ui_state["bg_rgb"],
        "is_light": ui_state["is_light"],
    }

    def apply_modal_state(new_modal: dict) -> None:
        active = bool(new_modal.get("active", False))
        if not active:
            next_state = {**modal_state, "active": False}
        else:
            panel_hex = str(new_modal.get("panel_hex") or ui_state["bg_hex"])
            scrim_hex = str(new_modal.get("scrim_hex") or ui_state["bg_hex"])
            border_hex = str(new_modal.get("border_hex") or panel_hex)
            next_state = {
                "active": True,
                "col": int(new_modal.get("col") or 0),
                "row": int(new_modal.get("row") or 0),
                "cols": int(new_modal.get("cols") or 0),
                "rows": int(new_modal.get("rows") or 0),
                "panel_hex": panel_hex,
                "scrim_hex": scrim_hex,
                "border_hex": border_hex,
                "panel_rgb": hex_to_rgb_unit(panel_hex, ui_state["bg_rgb"]),
                "scrim_rgb": hex_to_rgb_unit(scrim_hex, ui_state["bg_rgb"]),
                "border_rgb": hex_to_rgb_unit(border_hex, ui_state["bg_rgb"]),
                "is_light": bool(new_modal.get("is_light", ui_state["is_light"])),
            }
        if next_state != modal_state:
            modal_state.update(next_state)
            win.queue_draw()

    win._apply_modal_state = apply_modal_state  # type: ignore[attr-defined]
    win._sync_live_files = None  # type: ignore[attr-defined]

    win_state = {"maximized": False}
    win._window_state = win_state  # type: ignore[attr-defined]
    win._on_window_state_changed = None  # type: ignore[attr-defined]

    def on_window_state_event(_widget: Gtk.Widget, event: Gdk.EventWindowState) -> bool:
        is_max = bool(event.new_window_state & Gdk.WindowState.MAXIMIZED)
        if is_max != win_state["maximized"]:
            win_state["maximized"] = is_max
            cb = getattr(win, "_on_window_state_changed", None)
            if callable(cb):
                cb(is_max)
        return False

    def apply_window_action(action: str) -> None:
        act = (action or "").strip()
        if act == "minimize":
            win.iconify()
        elif act == "toggle_maximize":
            if win_state["maximized"]:
                win.unmaximize()
            else:
                win.maximize()
        elif act == "maximize":
            win.maximize()
        elif act == "unmaximize":
            win.unmaximize()

    win._apply_window_action = apply_window_action  # type: ignore[attr-defined]
    win.connect("window-state-event", on_window_state_event)

    cursor_cache: dict[str, Gdk.Cursor | None] = {}

    def apply_bezel_cursor(name: str | None) -> None:
        gdk_win = win.get_window()
        if gdk_win is None:
            return
        if name is None:
            gdk_win.set_cursor(None)
            return
        if name not in cursor_cache:
            display = win.get_display()
            cursor_cache[name] = (
                Gdk.Cursor.new_from_name(display, name) if display is not None else None
            )
        gdk_win.set_cursor(cursor_cache[name])

    def on_draw(widget: Gtk.Widget, cr: cairo.Context) -> bool:
        sync_cb = getattr(win, "_sync_live_files", None)
        if callable(sync_cb):
            sync_cb()

        alloc = widget.get_allocation()
        modal_active = bool(modal_state["active"])
        frame_bg = modal_state["scrim_rgb"] if modal_active else ui_state["bg_rgb"]
        frame_light = modal_state["is_light"] if modal_active else ui_state["is_light"]
        frame_aged = (not modal_active) and (ui_state["theme_id"] == "aged-parchment")
        draw_apple_window_frame(
            cr,
            float(alloc.width),
            float(alloc.height),
            win.is_active(),
            bg_rgb=frame_bg,
            is_light=frame_light,
            aged_paper=frame_aged,
        )
        child = win.get_child()
        if child is not None:
            inner_w = max(1.0, float(alloc.width - 2 * PADDING))
            inner_h = max(1.0, float(alloc.height - 2 * PADDING))
            cr.save()
            add_rounded_rect_path(
                cr,
                float(PADDING),
                float(PADDING),
                inner_w,
                inner_h,
                max(8.0, CORNER_RADIUS - 2.0),
            )
            cr.clip()
            win.propagate_draw(child, cr)
            if modal_active:
                v_alloc = vte.get_allocation()
                if v_alloc.width > 0 and v_alloc.height > 0:
                    cw = max(4.0, float(vte.get_char_width()))
                    ch = max(8.0, float(vte.get_char_height()))
                    round_modal_card_plate(
                        cr,
                        float(v_alloc.x),
                        float(v_alloc.y),
                        cw,
                        ch,
                        modal_state,
                    )
            cr.restore()
        return True

    def on_win_motion(_widget: Gtk.Widget, event: Gdk.EventMotion) -> bool:
        alloc = win.get_allocation()
        hit = detect_resize_edge(alloc.width, alloc.height, event.x, event.y)
        apply_bezel_cursor(hit[1] if hit is not None else None)
        return False

    def on_win_leave(_widget: Gtk.Widget, _event: Gdk.EventCrossing) -> bool:
        apply_bezel_cursor(None)
        return False

    def on_vte_enter(_widget: Gtk.Widget, _event: Gdk.EventCrossing) -> bool:
        apply_bezel_cursor(None)
        return False

    def on_win_button_press(_widget: Gtk.Widget, event: Gdk.EventButton) -> bool:
        if event.button != 1:
            return False
        alloc = win.get_allocation()
        hit = detect_resize_edge(alloc.width, alloc.height, event.x, event.y)
        gdk_win = win.get_window()
        if hit is not None and gdk_win is not None:
            gdk_win.begin_resize_drag(
                hit[0], event.button, int(event.x_root), int(event.y_root), event.time
            )
            return True
        return False

    def on_vte_button_press(_widget: Gtk.Widget, event: Gdk.EventButton) -> bool:
        if event.button != 1:
            return False
        mods = event.state & Gtk.accelerator_get_default_mod_mask()
        alt = bool(mods & Gdk.ModifierType.MOD1_MASK)
        alloc = vte.get_allocation()
        cw = max(4, int(vte.get_char_width()))
        ch = max(8, int(vte.get_char_height()))
        # Top brand bar left/center drag area (keep right 32 cols free for [CLI] [ 󰖰 ] [ 󰖯 ] [ 󰖭 ])
        in_header_drag = (
            vte.get_row_count() >= 34
            and 0 <= event.y < 3 * ch
            and 0 <= event.x < max(0, alloc.width - 32 * cw)
        )
        if alt or in_header_drag:
            gdk_win = win.get_window()
            if gdk_win is not None:
                gdk_win.begin_move_drag(
                    event.button, int(event.x_root), int(event.y_root), event.time
                )
                return True
        return False

    def resize_grid_by(d_cols: int, d_rows: int) -> None:
        cur_cols = max(80, int(vte.get_column_count()))
        cur_rows = max(24, int(vte.get_row_count()))
        cw = max(4, int(vte.get_char_width()))
        ch = max(8, int(vte.get_char_height()))
        new_cols = max(80, min(320, cur_cols + d_cols))
        new_rows = max(24, min(120, cur_rows + d_rows))
        target_w = new_cols * cw + 2 * PADDING
        target_h = new_rows * ch + 2 * PADDING
        gdk_win = win.get_window()
        display = win.get_display()
        if gdk_win is not None and display is not None:
            mon = display.get_monitor_at_window(gdk_win)
            if mon is not None:
                work = mon.get_workarea()
                target_w = min(target_w, max(80 * cw + 2 * PADDING, work.width))
                target_h = min(target_h, max(24 * ch + 2 * PADDING, work.height))
        win.resize(target_w, target_h)

    def on_vte_key_press(_widget: Gtk.Widget, event: Gdk.EventKey) -> bool:
        mods = event.state & Gtk.accelerator_get_default_mod_mask()
        ctrl = bool(mods & Gdk.ModifierType.CONTROL_MASK)
        alt = bool(mods & Gdk.ModifierType.MOD1_MASK)
        shift = bool(mods & Gdk.ModifierType.SHIFT_MASK)
        kv = event.keyval

        if ctrl and alt:
            csi_7 = {
                Gdk.KEY_Up: b"\x1b[1;7A",
                Gdk.KEY_Down: b"\x1b[1;7B",
                Gdk.KEY_Right: b"\x1b[1;7C",
                Gdk.KEY_Left: b"\x1b[1;7D",
            }.get(kv)
            if csi_7 is not None:
                vte.feed_child(csi_7)
                return True

        if ctrl and not alt:
            if kv == Gdk.KEY_Left:
                resize_grid_by(-6, 0)
                return True
            if kv == Gdk.KEY_Right:
                resize_grid_by(6, 0)
                return True
            if kv == Gdk.KEY_Up:
                resize_grid_by(0, -3)
                return True
            if kv == Gdk.KEY_Down:
                resize_grid_by(0, 3)
                return True
            if kv in (Gdk.KEY_v, Gdk.KEY_V):
                vte.paste_clipboard()
                return True
            if kv in (Gdk.KEY_c, Gdk.KEY_C):
                if vte.get_has_selection():
                    vte.copy_clipboard_format(Vte.Format.TEXT)
                    return True
                if shift:
                    vte.feed_child(b"\x03")
                    return True

        if shift and not ctrl and not alt and kv in (Gdk.KEY_Return, Gdk.KEY_KP_Enter):
            vte.feed_child(b"\n")
            return True

        if alt and not ctrl and not shift:
            if kv == Gdk.KEY_Up:
                vte.feed_child(b"\x1b[1;3A")
                return True
            if kv == Gdk.KEY_Down:
                vte.feed_child(b"\x1b[1;3B")
                return True

        return False

    win.connect("draw", on_draw)
    win.connect("motion-notify-event", on_win_motion)
    win.connect("leave-notify-event", on_win_leave)
    win.connect("button-press-event", on_win_button_press)
    vte.connect("enter-notify-event", on_vte_enter)
    vte.connect("button-press-event", on_vte_button_press)
    vte.connect("key-press-event", on_vte_key_press)

    return win, vte


class HostIpcServer:
    """Event-driven bidirectional JSONL Unix domain socket IPC server for the GTK host."""

    def __init__(self, sock_path: Path, on_message) -> None:
        self.sock_path = sock_path
        self._on_message = on_message
        self._server: socket.socket | None = None
        self._client: socket.socket | None = None
        self._buf = bytearray()
        self._server_watch: int | None = None
        self._client_watch: int | None = None
        self._last_maximized: bool | None = None

        try:
            sock_path.unlink(missing_ok=True)
        except OSError:
            pass
        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        srv.bind(str(sock_path))
        srv.listen(4)
        srv.setblocking(False)
        self._server = srv
        self._server_watch = GLib.io_add_watch(
            srv.fileno(), GLib.IO_IN, self._on_accept
        )

    def _close_client(self) -> None:
        if self._client_watch is not None:
            GLib.source_remove(self._client_watch)
            self._client_watch = None
        if self._client is not None:
            try:
                self._client.close()
            except OSError:
                pass
            self._client = None
        self._buf.clear()

    def _on_accept(self, _fd: int, _cond: int) -> bool:
        if self._server is None:
            return False
        try:
            conn, _ = self._server.accept()
            conn.setblocking(False)
        except OSError:
            return True
        self._close_client()
        self._client = conn
        self._client_watch = GLib.io_add_watch(
            conn.fileno(),
            GLib.IO_IN | GLib.IO_HUP | GLib.IO_ERR,
            self._on_client_readable,
        )
        if self._last_maximized is not None:
            self.send_window_state(self._last_maximized)
        return True

    def _on_client_readable(self, _fd: int, _cond: int) -> bool:
        if self._client is None:
            return False
        try:
            chunk = self._client.recv(8192)
        except BlockingIOError:
            return True
        except OSError:
            self._close_client()
            return False
        if not chunk:
            self._close_client()
            return False
        self._buf.extend(chunk)
        while True:
            nl = self._buf.find(b"\n")
            if nl < 0:
                break
            raw_line = bytes(self._buf[:nl]).decode("utf-8", errors="ignore").strip()
            del self._buf[: nl + 1]
            if not raw_line:
                continue
            try:
                msg = json.loads(raw_line)
            except Exception:
                continue
            if isinstance(msg, dict):
                self._on_message(msg)
        return True

    def send_window_state(self, is_maximized: bool) -> None:
        self._last_maximized = bool(is_maximized)
        if self._client is None:
            return
        payload = (json.dumps({"type": "window_state", "maximized": bool(is_maximized)}) + "\n").encode("utf-8")
        try:
            self._client.sendall(payload)
        except OSError:
            self._close_client()

    def close(self) -> None:
        self._close_client()
        if self._server_watch is not None:
            GLib.source_remove(self._server_watch)
            self._server_watch = None
        if self._server is not None:
            try:
                self._server.close()
            except OSError:
                pass
            self._server = None
        try:
            self.sock_path.unlink(missing_ok=True)
        except OSError:
            pass


def run_self_test() -> int:
    w, h = 320, 200
    surf = cairo.ImageSurface(cairo.FORMAT_ARGB32, w, h)
    cr = cairo.Context(surf)
    draw_apple_window_frame(cr, float(w), float(h), is_active=True)
    surf.flush()
    data = bytes(surf.get_data())

    def px(px_x: int, px_y: int) -> tuple[int, int, int, int]:
        # Cairo ARGB32 on little-endian stores bytes as [B, G, R, A]
        idx = (px_y * w + px_x) * 4
        b, g, r, a = data[idx], data[idx + 1], data[idx + 2], data[idx + 3]
        return (r, g, b, a)

    # 1. All 4 outer corners must be 100% transparent
    for corner in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)]:
        rgba = px(*corner)
        assert rgba[3] == 0, f"expected transparent outer corner at {corner}, got {rgba}"

    # 2. Inner VTE corner (8, 8) and center (160, 100) must be opaque #181716
    assert px(PADDING, PADDING) == (24, 23, 22, 255), f"at (8,8): {px(PADDING, PADDING)}"
    assert px(w // 2, h // 2) == (24, 23, 22, 255), f"at center: {px(w // 2, h // 2)}"

    # 3. Anti-aliased partial-alpha pixels must appear on corner contour
    ramp_alphas = [px(ix, 3)[3] for ix in range(0, 14)]
    assert any(0 < a < 255 for a in ramp_alphas), f"expected anti-aliased edge ramp: {ramp_alphas}"

    # 4. Top specular rim (160, 1) > bottom catch-light (160, 198) > base (24, 23, 22)
    top_rim = px(w // 2, 1)
    bot_rim = px(w // 2, h - 2)
    base_luma = 24 + 23 + 22
    top_luma = sum(top_rim[:3])
    bot_luma = sum(bot_rim[:3])
    assert top_luma > bot_luma > base_luma, (
        f"expected Apple specular directional rim top({top_rim}) > bot({bot_rim}) > base(24,23,22)"
    )

    # 5. Outer edge pixels along top/sides/bottom must stay dark (never white)
    for edge in [(w // 2, 0), (0, h // 2), (w - 1, h // 2), (w // 2, h - 1)]:
        ergba = px(*edge)
        assert max(ergba[:3]) < 40, f"expected dark outer edge at {edge}, got {ergba}"

    # 6. Build full GTK3 + VTE widget hierarchy cleanly without mapping a visible window
    win, vte = build_window(120, 38)
    assert vte.get_column_count() == 120
    assert vte.get_row_count() == 38
    assert not win.get_decorated()

    win.realize()
    display = Gdk.Display.get_default()
    if display is not None and type(display).__name__ == "GdkWaylandDisplay":
        assert announce_wayland_frameless_csd(win), (
            "expected announce_wayland_frameless_csd(win) to return True on GdkWaylandDisplay"
        )

    rect = Gdk.Rectangle()
    rect.x = 0
    rect.y = 0
    rect.width = 400
    rect.height = 300
    win.size_allocate(rect)
    w_surf = cairo.ImageSurface(cairo.FORMAT_ARGB32, 400, 300)
    w_cr = cairo.Context(w_surf)
    win.emit("draw", w_cr)
    w_surf.flush()
    w_data = bytes(w_surf.get_data())
    assert w_data[3] == 0, f"expected full window draw corner (0,0) alpha == 0, got {w_data[3]}"
    # Verify on_draw actually painted #181716 inside the window frame
    mid_idx = (150 * 400 + 200) * 4
    mid_rgb = (w_data[mid_idx + 2], w_data[mid_idx + 1], w_data[mid_idx], w_data[mid_idx + 3])
    assert mid_rgb == (24, 23, 22, 255), f"expected #181716 center on full win draw, got {mid_rgb}"
    # Verify outer top-center pixel on full win draw stays dark/no Breeze white border
    top_idx = (0 * 400 + 200) * 4
    top_edge_rgb = (w_data[top_idx + 2], w_data[top_idx + 1], w_data[top_idx], w_data[top_idx + 3])
    assert max(top_edge_rgb[:3]) < 40, f"expected dark top edge on full win draw, got {top_edge_rgb}"

    # 7. Verify system monospace font parsers & Dehua Porcelain Light Mode (#F3E7CC) live switch
    assert parse_kdeglobals_fixed_font("[General]\nfixed=JetBrains Mono,10,-1,5,400,0,0,0,0,0\n") == "JetBrains Mono"
    assert parse_gsettings_monospace_font("'Ubuntu Mono 11'\n") == "Ubuntu Mono"
    assert normalize_font_family("") == SYSTEM_FONT_FAMILY
    assert normalize_font_family("monospace") == SYSTEM_FONT_FAMILY
    assert normalize_font_family("SYSTEM") == SYSTEM_FONT_FAMILY
    assert resolve_effective_font_family("system") == detect_system_mono_font()
    assert resolve_effective_font_family("LXGW WenKai Mono") == "LXGW WenKai Mono"

    win._apply_ui_settings(  # type: ignore[attr-defined]
        {
            "bg_hex": "#F3E7CC",
            "fg_hex": "#242426",
            "is_light": True,
            "font_family": "system",
            "font_size": 11,
        }
    )
    l_surf = cairo.ImageSurface(cairo.FORMAT_ARGB32, 400, 300)
    l_cr = cairo.Context(l_surf)
    win.emit("draw", l_cr)
    l_surf.flush()
    l_data = bytes(l_surf.get_data())
    assert l_data[3] == 0, f"expected light mode outer corner alpha == 0, got {l_data[3]}"
    l_mid_idx = (150 * 400 + 200) * 4
    l_mid_rgb = (l_data[l_mid_idx + 2], l_data[l_mid_idx + 1], l_data[l_mid_idx], l_data[l_mid_idx + 3])
    assert l_mid_rgb == (243, 231, 204, 255), f"expected #F3E7CC center in light mode, got {l_mid_rgb}"

    # 8. Verify Aged Parchment theme (#E0CFAE) adds soft oxidized edge bezel vignette cleanly
    win._apply_ui_settings(  # type: ignore[attr-defined]
        {
            "theme_id": "aged-parchment",
            "bg_hex": "#E0CFAE",
            "fg_hex": "#2C2620",
            "is_light": True,
            "font_family": "LXGW WenKai Mono",
            "font_size": 10,
        }
    )
    a_surf = cairo.ImageSurface(cairo.FORMAT_ARGB32, 400, 300)
    a_cr = cairo.Context(a_surf)
    win.emit("draw", a_cr)
    a_surf.flush()
    a_data = bytes(a_surf.get_data())
    assert a_data[3] == 0, f"expected aged-parchment outer corner alpha == 0, got {a_data[3]}"
    a_mid_idx = (150 * 400 + 200) * 4
    a_mid_rgb = (a_data[a_mid_idx + 2], a_data[a_mid_idx + 1], a_data[a_mid_idx], a_data[a_mid_idx + 3])
    assert a_mid_rgb == (224, 207, 174, 255), f"expected #E0CFAE center in aged parchment, got {a_mid_rgb}"
    a_edge_idx = (150 * 400 + 3) * 4
    a_edge_rgb = (a_data[a_edge_idx + 2], a_data[a_edge_idx + 1], a_data[a_edge_idx], a_data[a_edge_idx + 3])
    assert sum(a_edge_rgb[:3]) < sum(a_mid_rgb[:3]), (
        f"expected oxidized bezel edge ({a_edge_rgb}) darker than center ({a_mid_rgb})"
    )

    # 9. Verify inner child circular rounded clip rounds off 90-degree corners (frosted modal backdrop)
    clip_surf = cairo.ImageSurface(cairo.FORMAT_ARGB32, 200, 140)
    clip_cr = cairo.Context(clip_surf)
    add_rounded_rect_path(
        clip_cr,
        float(PADDING),
        float(PADDING),
        float(200 - 2 * PADDING),
        float(140 - 2 * PADDING),
        max(8.0, CORNER_RADIUS - 2.0),
    )
    clip_cr.clip()
    clip_cr.set_source_rgba(0.1, 0.2, 0.3, 1.0)
    clip_cr.paint()
    clip_surf.flush()
    cdata = bytes(clip_surf.get_data())
    # Top-left and bottom-left corners right inside PADDING (x=8, y=8 and x=8, y=131) must be clipped out!
    tl_corner_alpha = cdata[(PADDING * 200 + PADDING) * 4 + 3]
    bl_corner_alpha = cdata[((140 - PADDING - 1) * 200 + PADDING) * 4 + 3]
    assert tl_corner_alpha == 0 and bl_corner_alpha == 0, (
        f"expected rounded inner clip corners to stay transparent, got {(tl_corner_alpha, bl_corner_alpha)}"
    )

    # 10. Verify round_modal_card_plate masks off sharp 90° VTE bg_panel corners across 9pt..14pt metrics
    for cw_t, ch_t in [(7.0, 17.0), (8.0, 19.0), (11.0, 26.0)]:
        mw_t, mh_t = 480, 320
        m_surf = cairo.ImageSurface(cairo.FORMAT_ARGB32, mw_t, mh_t)
        m_cr = cairo.Context(m_surf)
        scrim_t = hex_to_rgb_unit("#D9CCB1")
        panel_t = hex_to_rgb_unit("#F3E7CC")
        m_cr.set_source_rgba(scrim_t[0], scrim_t[1], scrim_t[2], 1.0)
        m_cr.paint()
        vx_t, vy_t = 8.0, 8.0
        col_t, row_t, cols_t, rows_t = 5, 2, 30, 10
        mx_t = vx_t + col_t * cw_t
        my_t = vy_t + row_t * ch_t
        rect_w = cols_t * cw_t
        rect_h = rows_t * ch_t
        m_cr.set_source_rgba(panel_t[0], panel_t[1], panel_t[2], 1.0)
        m_cr.rectangle(mx_t, my_t, rect_w, rect_h)
        m_cr.fill()
        round_modal_card_plate(
            m_cr,
            vx_t,
            vy_t,
            cw_t,
            ch_t,
            {
                "col": col_t,
                "row": row_t,
                "cols": cols_t,
                "rows": rows_t,
                "panel_rgb": panel_t,
                "scrim_rgb": scrim_t,
                "border_rgb": hex_to_rgb_unit("#B94135"),
            },
        )
        m_surf.flush()
        mdata = bytes(m_surf.get_data())

        def mpx(px_x: int, px_y: int) -> tuple[int, int, int]:
            idx = (px_y * mw_t + px_x) * 4
            return (mdata[idx + 2], mdata[idx + 1], mdata[idx])

        # Sharp 90° VTE cell corners must be masked to scrim (217, 204, 177), NOT panel (243, 231, 204)
        for cx_p, cy_p in [
            (int(mx_t), int(my_t)),
            (int(mx_t + rect_w) - 1, int(my_t)),
            (int(mx_t), int(my_t + rect_h) - 1),
            (int(mx_t + rect_w) - 1, int(my_t + rect_h) - 1),
        ]:
            got_c = mpx(cx_p, cy_p)
            assert got_c == (217, 204, 177), (
                f"expected sharp corner ({cx_p},{cy_p}) masked to scrim at {(cw_t, ch_t)}, got {got_c}"
            )
        # Interior center and header col+2 row+0 must remain intact panel #F3E7CC
        assert mpx(int(mx_t + rect_w / 2), int(my_t + rect_h / 2)) == (243, 231, 204)
        assert mpx(int(mx_t + 2 * cw_t), int(my_t + ch_t / 2)) == (243, 231, 204)

    # 11. Verify window minimize / toggle_maximize actions execute cleanly on realized window
    win._apply_window_action("minimize")  # type: ignore[attr-defined]
    win._apply_window_action("toggle_maximize")  # type: ignore[attr-defined]

    # 12. Verify bidirectional AF_UNIX JSONL HostIpcServer round-trip (modal + action + settings + window_state)
    received_msgs: list[dict] = []
    test_sock = Path(tempfile.gettempdir()) / f"ratatui_host_ipc_selftest_{os.getpid()}.sock"
    ipc_srv = HostIpcServer(test_sock, lambda msg: received_msgs.append(msg))
    try:
        cli = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        cli.settimeout(2.0)
        cli.connect(str(test_sock))
        cli.sendall(
            (
                json.dumps({"type": "modal", "active": True, "col": 4, "row": 2, "cols": 20, "rows": 8})
                + "\n"
                + json.dumps({"type": "window_action", "seq": 1, "action": "minimize"})
                + "\n"
                + json.dumps({"type": "window_action", "seq": 2, "action": "toggle_maximize"})
                + "\n"
            ).encode("utf-8")
        )
        ctx = GLib.MainContext.default()
        for _ in range(40):
            while ctx.pending():
                ctx.iteration(False)
            if len(received_msgs) >= 3:
                break
            import time

            time.sleep(0.01)
        assert len(received_msgs) == 3, f"expected 3 IPC messages, got {received_msgs}"
        assert received_msgs[0]["type"] == "modal" and received_msgs[0]["active"] is True
        assert received_msgs[1]["seq"] == 1 and received_msgs[2]["seq"] == 2
        ipc_srv.send_window_state(True)
        reply_raw = cli.recv(4096).decode("utf-8").strip()
        reply_obj = json.loads(reply_raw)
        assert reply_obj == {"type": "window_state", "maximized": True}, f"unexpected reply {reply_obj}"
        cli.close()
    finally:
        ipc_srv.close()

    win.destroy()

    print("SELF_TEST_OK")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--cols", type=int, default=160)
    parser.add_argument("--rows", type=int, default=46)
    args, remainder = parser.parse_known_args()

    if args.self_test:
        return run_self_test()

    if remainder and remainder[0] == "--":
        remainder = remainder[1:]
    if not remainder:
        print("missing child command after --", file=sys.stderr)
        return 2

    cols = max(80, min(320, args.cols))
    rows = max(24, min(120, args.rows))
    initial_ui = load_ui_settings_dict()
    win, vte = build_window(cols, rows, initial_ui=initial_ui)

    runtime_dir = Path(os.environ.get("XDG_RUNTIME_DIR") or tempfile.gettempdir())
    host_sock = runtime_dir / f"ratatui_anticli_host_{os.getpid()}.sock"
    last_action_seq = [0]

    def handle_ipc_message(msg: dict) -> None:
        mtype = str(msg.get("type") or "")
        if mtype == "modal":
            win._apply_modal_state(msg)  # type: ignore[attr-defined]
            win.queue_draw()
        elif mtype == "window_action":
            seq = int(msg.get("seq") or 0)
            if seq > last_action_seq[0]:
                last_action_seq[0] = seq
                win._apply_window_action(str(msg.get("action") or ""))  # type: ignore[attr-defined]
        elif mtype == "ui_settings":
            settings = msg.get("settings")
            if isinstance(settings, dict):
                win._apply_ui_settings(settings)  # type: ignore[attr-defined]

    ipc_server = HostIpcServer(host_sock, handle_ipc_message)
    win._on_window_state_changed = ipc_server.send_window_state  # type: ignore[attr-defined]
    vte.connect("contents-changed", lambda *_args: win.queue_draw())

    env_map = os.environ.copy()
    env_map["RATATUI_ANTICLI_ROUNDED_HOST"] = "1"
    env_map["RATATUI_ANTICLI_HOST_SOCK"] = str(host_sock)
    env_map.setdefault("COLORTERM", "truecolor")
    env_map.setdefault("TERM", "xterm-256color")
    envv = [f"{k}={v}" for k, v in env_map.items()]

    def cleanup_runtime_files() -> None:
        ipc_server.close()

    def on_child_exited(_term: Vte.Terminal, status: int) -> None:
        cleanup_runtime_files()
        Gtk.main_quit()
        sys.exit(0 if status == 0 else 1)

    def on_spawned(_term: Vte.Terminal, _pid: int, error: GLib.Error | None) -> None:
        if error is not None:
            print(f"spawn failed: {error}", file=sys.stderr)
            cleanup_runtime_files()
            Gtk.main_quit()

    def on_destroy(*_args) -> None:
        cleanup_runtime_files()
        Gtk.main_quit()

    win.connect("destroy", on_destroy)
    vte.connect("child-exited", on_child_exited)

    win.show_all()
    vte.grab_focus()

    vte.spawn_async(
        Vte.PtyFlags.DEFAULT,
        os.getcwd(),
        remainder,
        envv,
        GLib.SpawnFlags.DEFAULT,
        None,
        None,
        -1,
        None,
        on_spawned,
    )

    try:
        Gtk.main()
    finally:
        cleanup_runtime_files()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
