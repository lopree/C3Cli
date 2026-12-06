use crate::domain::{
    CpuTickSample, MemUsageSnapshot, UiSettings, WindowDimensions, parse_proc_meminfo,
    parse_proc_stat_cpu,
};
use crate::runtime::json_store::{atomic_write_bytes, ui_settings_payload_json};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

/// Bidirectional newline-delimited JSON Unix socket client for the rounded GTK3/VTE host shell
/// (`src/macos_shell.py`), eliminating periodic file polling on both sides.
#[derive(Clone, Default)]
pub struct HostIpcClient {
    #[cfg(unix)]
    writer: Arc<Mutex<Option<std::os::unix::net::UnixStream>>>,
}

impl HostIpcClient {
    #[cfg(unix)]
    pub fn connect_to_path(
        sock_path: &Path,
        on_window_state: impl Fn(bool) + Send + 'static,
    ) -> io::Result<Self> {
        let stream = std::os::unix::net::UnixStream::connect(sock_path)?;
        let reader_stream = stream.try_clone()?;
        thread::Builder::new()
            .name("anticli-host-ipc-rx".into())
            .spawn(move || {
                let reader = BufReader::new(reader_stream);
                for line in reader.lines().map_while(Result::ok) {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
                        && val.get("type").and_then(|v| v.as_str()) == Some("window_state")
                        && let Some(maximized) = val.get("maximized").and_then(|v| v.as_bool())
                    {
                        on_window_state(maximized);
                    }
                }
            })?;
        Ok(Self {
            writer: Arc::new(Mutex::new(Some(stream))),
        })
    }

    pub fn connect_from_env(on_window_state: impl Fn(bool) + Send + 'static) -> Option<Self> {
        if cfg!(test) {
            return None;
        }
        #[cfg(unix)]
        {
            let path = std::env::var_os("RATATUI_ANTICLI_HOST_SOCK").filter(|v| !v.is_empty())?;
            Self::connect_to_path(Path::new(&path), on_window_state).ok()
        }
        #[cfg(not(unix))]
        {
            let _ = on_window_state;
            None
        }
    }

    pub fn send_json_value(&self, val: &serde_json::Value) -> bool {
        #[cfg(unix)]
        {
            let Ok(mut line) = serde_json::to_string(val) else {
                return false;
            };
            line.push('\n');
            let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            let Some(stream) = guard.as_mut() else {
                return false;
            };
            if stream.write_all(line.as_bytes()).is_ok() && stream.flush().is_ok() {
                return true;
            }
            *guard = None;
            false
        }
        #[cfg(not(unix))]
        {
            let _ = val;
            false
        }
    }

    pub fn send_window_action(&self, seq: u64, action: &str) -> bool {
        self.send_json_value(&serde_json::json!({
            "type": "window_action",
            "seq": seq,
            "action": action,
        }))
    }

    pub fn send_ui_settings(&self, settings: &UiSettings) -> bool {
        self.send_json_value(&serde_json::json!({
            "type": "ui_settings",
            "settings": ui_settings_payload_json(settings),
        }))
    }

    pub fn send_modal_overlay_json(&self, modal_payload: &serde_json::Value) -> bool {
        let mut obj = modal_payload.as_object().cloned().unwrap_or_default();
        obj.insert("type".into(), serde_json::Value::String("modal".into()));
        self.send_json_value(&serde_json::Value::Object(obj))
    }
}

#[derive(Default)]
struct ResizeQueueState {
    pending: Option<WindowDimensions>,
    worker_spawned: bool,
}

static RESIZE_QUEUE: OnceLock<Arc<(Mutex<ResizeQueueState>, std::sync::Condvar)>> = OnceLock::new();

/// Queues a non-blocking host terminal window resize on a serialized background worker.
pub fn enqueue_host_window_resize(target: WindowDimensions) {
    let clamped = WindowDimensions::clamped(target.columns, target.lines);
    let queue = RESIZE_QUEUE.get_or_init(|| {
        Arc::new((
            Mutex::new(ResizeQueueState::default()),
            std::sync::Condvar::new(),
        ))
    });

    let mut guard = queue.0.lock().unwrap_or_else(|e| e.into_inner());
    guard.pending = Some(clamped);
    let need_spawn = !guard.worker_spawned;
    if need_spawn {
        guard.worker_spawned = true;
    }
    queue.1.notify_one();
    drop(guard);

    if need_spawn {
        let q = Arc::clone(queue);
        let _ = thread::Builder::new()
            .name("anticli-win-resize".into())
            .spawn(move || {
                loop {
                    let next_target = {
                        let mut state = q.0.lock().unwrap_or_else(|e| e.into_inner());
                        while state.pending.is_none() {
                            state = q.1.wait(state).unwrap_or_else(|e| e.into_inner());
                        }
                        state.pending.take()
                    };
                    if let Some(target) = next_target {
                        apply_host_window_resize(target);
                        thread::sleep(Duration::from_millis(25));
                    }
                }
            });
    }
}

fn apply_host_window_resize(target: WindowDimensions) {
    // 1. Query current TTY columns/rows as live grid baseline.
    let (cur_cols, cur_rows) = match ratatui::crossterm::terminal::size() {
        Ok((c, r)) if c > 0 && r > 0 => (c, r),
        _ => return,
    };

    if cur_cols == target.columns && cur_rows == target.lines {
        return;
    }

    // 2. Emit dtterm CSI 8 resize sequence (honored by xterm/kitty/wezterm/some VTE terminals).
    let esc = format!("\x1b[8;{};{}t", target.lines, target.columns);
    if let Ok(mut tty) = fs::OpenOptions::new().write(true).open("/dev/tty") {
        let _ = io::Write::write_all(&mut tty, esc.as_bytes());
        let _ = io::Write::flush(&mut tty);
    }

    // 3. On KDE Plasma Wayland (Alacritty ignores CSI 8), resize via KWin 6 script using logical geometry.
    let _ = try_kwin_resize_to_grid(cur_cols, cur_rows, target.columns, target.lines);
}

const KWIN_TARGET_WINDOW_PREAMBLE: &str = r#"
const isTarget = function(c) {
    if (!c) return false;
    const cls = String(c.resourceClass || "");
    const name = String(c.resourceName || "");
    const cap = String(c.caption || "");
    return cls.indexOf("RatatuiAntiCli") !== -1
        || name.indexOf("RatatuiAntiCli") !== -1
        || cap.indexOf("RatatuiAntiCli") !== -1;
};
let w = isTarget(workspace.activeWindow) ? workspace.activeWindow : null;
if (!w && workspace.windowList) {
    const list = workspace.windowList();
    for (let i = 0; i < list.length; i++) {
        if (isTarget(list[i])) {
            w = list[i];
            break;
        }
    }
}
if (!w) w = workspace.activeWindow;
if (!w) return;
try {
    if (w.fullScreen) w.fullScreen = false;
    if (w.setMaximize) w.setMaximize(false, false);
    if (w.quickTileMode !== undefined && w.quickTileMode !== 0) w.quickTileMode = 0;
} catch (e) {}
"#;

fn run_kwin_temp_script(tag: &str, js_code: &str) -> bool {
    let qdbus_bin = ["qdbus6", "qdbus"].into_iter().find(|bin| {
        Command::new(bin)
            .arg("--help")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok()
    });
    let Some(qdbus) = qdbus_bin else {
        return false;
    };

    let plugin_name = format!("ratatui_anticli_{tag}_{}", std::process::id());
    let script_path = std::env::temp_dir().join(format!("{plugin_name}.js"));
    if atomic_write_bytes(&script_path, js_code.as_bytes()).is_err() {
        return false;
    }

    let _ = Command::new(qdbus)
        .args([
            "org.kde.KWin",
            "/Scripting",
            "org.kde.kwin.Scripting.unloadScript",
            &plugin_name,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let load_out = Command::new(qdbus)
        .args([
            "org.kde.KWin",
            "/Scripting",
            "org.kde.kwin.Scripting.loadScript",
            &script_path.to_string_lossy(),
            &plugin_name,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();

    let mut applied = false;
    if let Ok(out) = load_out
        && out.status.success()
    {
        let raw_id = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !raw_id.is_empty() && raw_id != "-1" {
            let candidates: Vec<String> = if raw_id.starts_with('/') {
                vec![raw_id]
            } else {
                vec![format!("/Scripting/Script{raw_id}"), format!("/{raw_id}")]
            };
            for obj_path in candidates {
                let run_ok = Command::new(qdbus)
                    .args(["org.kde.KWin", &obj_path, "org.kde.kwin.Script.run"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if run_ok {
                    applied = true;
                    thread::sleep(Duration::from_millis(20));
                    break;
                }
            }
        }
    }

    let _ = Command::new(qdbus)
        .args([
            "org.kde.KWin",
            "/Scripting",
            "org.kde.kwin.Scripting.unloadScript",
            &plugin_name,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = fs::remove_file(&script_path);
    applied
}

fn try_kwin_resize_to_grid(
    cur_cols: u16,
    cur_rows: u16,
    target_cols: u16,
    target_lines: u16,
) -> bool {
    let bezel_px = if std::env::var_os("RATATUI_ANTICLI_ROUNDED_HOST").is_some() {
        16
    } else {
        0
    };
    let js_code = format!(
        "(function() {{\n\
            {KWIN_TARGET_WINDOW_PREAMBLE}\n\
            const g = w.frameGeometry;\n\
            const cg = w.clientGeometry || g;\n\
            const decoW = Math.max(0, g.width - cg.width) + {bezel_px};\n\
            const decoH = Math.max(0, g.height - cg.height) + {bezel_px};\n\
            const cellW = Math.max(4.0, (cg.width - {bezel_px}) / {cur_cols});\n\
            const cellH = Math.max(8.0, (cg.height - {bezel_px}) / {cur_rows});\n\
            const maxArea = workspace.clientArea(KWin.MaximizeArea, w);\n\
            const nw = Math.max(480, Math.min(Math.round(decoW + ({target_cols}) * cellW), Math.floor(maxArea.width)));\n\
            const nh = Math.max(280, Math.min(Math.round(decoH + ({target_lines}) * cellH), Math.floor(maxArea.height)));\n\
            let nx = g.x;\n\
            let ny = g.y;\n\
            if (nx + nw > maxArea.x + maxArea.width) {{\n\
                nx = Math.max(maxArea.x, maxArea.x + maxArea.width - nw);\n\
            }}\n\
            if (ny + nh > maxArea.y + maxArea.height) {{\n\
                ny = Math.max(maxArea.y, maxArea.y + maxArea.height - nh);\n\
            }}\n\
            w.frameGeometry = {{ x: nx, y: ny, width: nw, height: nh }};\n\
        }})();\n"
    );
    run_kwin_temp_script("resize", &js_code)
}

#[derive(Default)]
struct MoveQueueState {
    pending_dx: i32,
    pending_dy: i32,
    worker_spawned: bool,
}

static MOVE_QUEUE: OnceLock<Arc<(Mutex<MoveQueueState>, std::sync::Condvar)>> = OnceLock::new();

/// Queues non-blocking whole-window translation (`Ctrl+Alt+方向键`) on a serialized worker,
/// accumulating rapid deltas so consecutive key presses move smoothly without drops.
pub fn enqueue_host_window_move(dx_px: i32, dy_px: i32) {
    if dx_px == 0 && dy_px == 0 {
        return;
    }
    let queue = MOVE_QUEUE.get_or_init(|| {
        Arc::new((
            Mutex::new(MoveQueueState::default()),
            std::sync::Condvar::new(),
        ))
    });

    let mut guard = queue.0.lock().unwrap_or_else(|e| e.into_inner());
    guard.pending_dx = guard.pending_dx.saturating_add(dx_px);
    guard.pending_dy = guard.pending_dy.saturating_add(dy_px);
    let need_spawn = !guard.worker_spawned;
    if need_spawn {
        guard.worker_spawned = true;
    }
    queue.1.notify_one();
    drop(guard);

    if need_spawn {
        let q = Arc::clone(queue);
        let _ = thread::Builder::new()
            .name("anticli-win-move".into())
            .spawn(move || {
                loop {
                    let (dx, dy) = {
                        let mut state = q.0.lock().unwrap_or_else(|e| e.into_inner());
                        while state.pending_dx == 0 && state.pending_dy == 0 {
                            state = q.1.wait(state).unwrap_or_else(|e| e.into_inner());
                        }
                        let dx = std::mem::take(&mut state.pending_dx);
                        let dy = std::mem::take(&mut state.pending_dy);
                        (dx, dy)
                    };
                    if dx != 0 || dy != 0 {
                        let _ = try_kwin_move_by(dx, dy);
                        thread::sleep(Duration::from_millis(20));
                    }
                }
            });
    }
}

fn try_kwin_move_by(dx_px: i32, dy_px: i32) -> bool {
    let js_code = format!(
        "(function() {{\n\
            {KWIN_TARGET_WINDOW_PREAMBLE}\n\
            const g = w.frameGeometry;\n\
            const maxArea = workspace.clientArea(KWin.MaximizeArea, w);\n\
            const minX = maxArea.x;\n\
            const maxX = Math.max(minX, maxArea.x + maxArea.width - g.width);\n\
            const minY = maxArea.y;\n\
            const maxY = Math.max(minY, maxArea.y + maxArea.height - g.height);\n\
            const nx = Math.round(Math.max(minX, Math.min(g.x + ({dx_px}), maxX)));\n\
            const ny = Math.round(Math.max(minY, Math.min(g.y + ({dy_px}), maxY)));\n\
            w.frameGeometry = {{ x: nx, y: ny, width: g.width, height: g.height }};\n\
        }})();\n"
    );
    run_kwin_temp_script("move", &js_code)
}

pub fn read_proc_stat_cpu() -> Option<CpuTickSample> {
    let raw = fs::read_to_string("/proc/stat").ok()?;
    parse_proc_stat_cpu(&raw)
}

pub fn read_proc_meminfo() -> Option<MemUsageSnapshot> {
    let raw = fs::read_to_string("/proc/meminfo").ok()?;
    parse_proc_meminfo(&raw)
}
