#![cfg_attr(test, allow(dead_code))]

use crate::domain::{
    CpuTickSample, MemUsageSnapshot, UiSettings, WindowDimensions, parse_proc_meminfo,
    parse_proc_stat_cpu,
};
use crate::runtime::json_store::{atomic_write_bytes, ui_settings_payload_json};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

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
                for line in BufReader::new(reader_stream).lines().map_while(Result::ok) {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(line.trim())
                        && val.get("type").and_then(|v| v.as_str()) == Some("window_state")
                        && let Some(max) = val.get("maximized").and_then(|v| v.as_bool())
                    {
                        on_window_state(max);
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
            let mut g = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            let Some(s) = g.as_mut() else { return false };
            if s.write_all(line.as_bytes()).is_ok() && s.flush().is_ok() {
                return true;
            }
            *g = None;
            false
        }
        #[cfg(not(unix))]
        {
            let _ = val;
            false
        }
    }

    pub fn send_window_action(&self, seq: u64, action: &str) -> bool {
        self.send_json_value(
            &serde_json::json!({ "type": "window_action", "seq": seq, "action": action }),
        )
    }

    pub fn send_ui_settings(&self, settings: &UiSettings) -> bool {
        self.send_json_value(&serde_json::json!({ "type": "ui_settings", "settings": ui_settings_payload_json(settings) }))
    }

    pub fn send_modal_overlay_json(&self, modal_payload: &serde_json::Value) -> bool {
        let mut obj = modal_payload.as_object().cloned().unwrap_or_default();
        obj.insert("type".into(), serde_json::Value::String("modal".into()));
        self.send_json_value(&serde_json::Value::Object(obj))
    }
}

type QueueSlot<S> = OnceLock<Arc<(Mutex<(S, bool)>, Condvar)>>;

fn enqueue_coalesced<S: Default + Send + 'static, T: Send + 'static>(
    slot: &'static QueueSlot<S>,
    thread_name: &str,
    pause_ms: u64,
    push: impl FnOnce(&mut S),
    take: impl Fn(&mut S) -> Option<T> + Send + 'static,
    run: impl Fn(T) + Send + 'static,
) {
    let q = slot.get_or_init(|| Arc::new((Mutex::new((S::default(), false)), Condvar::new())));
    let mut g = q.0.lock().unwrap_or_else(|e| e.into_inner());
    push(&mut g.0);
    let spawn = !g.1;
    if spawn {
        g.1 = true;
    }
    q.1.notify_one();
    drop(g);
    if spawn {
        let qc = Arc::clone(q);
        let _ = thread::Builder::new()
            .name(thread_name.into())
            .spawn(move || {
                loop {
                    let item = {
                        let mut st = qc.0.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(v) = take(&mut st.0) {
                                break v;
                            }
                            st = qc.1.wait(st).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    run(item);
                    thread::sleep(Duration::from_millis(pause_ms));
                }
            });
    }
}

static RESIZE_QUEUE: QueueSlot<Option<WindowDimensions>> = OnceLock::new();
static MOVE_QUEUE: QueueSlot<(i32, i32)> = OnceLock::new();

pub fn enqueue_host_window_resize(target: WindowDimensions) {
    let clamped = WindowDimensions::clamped(target.columns, target.lines);
    enqueue_coalesced(
        &RESIZE_QUEUE,
        "anticli-win-resize",
        25,
        |s| *s = Some(clamped),
        Option::take,
        apply_host_window_resize,
    );
}

pub fn enqueue_host_window_move(dx_px: i32, dy_px: i32) {
    if dx_px == 0 && dy_px == 0 {
        return;
    }
    enqueue_coalesced(
        &MOVE_QUEUE,
        "anticli-win-move",
        20,
        |(x, y)| {
            *x = x.saturating_add(dx_px);
            *y = y.saturating_add(dy_px);
        },
        |(x, y)| (*x != 0 || *y != 0).then(|| (std::mem::take(x), std::mem::take(y))),
        |(dx, dy)| {
            let _ = try_kwin_move_by(dx, dy);
        },
    );
}

fn apply_host_window_resize(target: WindowDimensions) {
    let Ok((cur_cols, cur_rows)) = ratatui::crossterm::terminal::size() else {
        return;
    };
    if cur_cols == 0 || cur_rows == 0 || (cur_cols == target.columns && cur_rows == target.lines) {
        return;
    }
    if let Ok(mut tty) = fs::OpenOptions::new().write(true).open("/dev/tty") {
        let _ = tty.write_all(format!("\x1b[8;{};{}t", target.lines, target.columns).as_bytes());
        let _ = tty.flush();
    }
    let _ = try_kwin_resize_to_grid(cur_cols, cur_rows, target.columns, target.lines);
}

const KWIN_PREAMBLE: &str = "const isTarget=c=>c&&(String(c.resourceClass||'').indexOf('RatatuiAntiCli')!==-1||String(c.resourceName||'').indexOf('RatatuiAntiCli')!==-1||String(c.caption||'').indexOf('RatatuiAntiCli')!==-1);let w=isTarget(workspace.activeWindow)?workspace.activeWindow:null;if(!w&&workspace.windowList){for(const x of workspace.windowList()){if(isTarget(x)){w=x;break;}}}if(!w)w=workspace.activeWindow;if(!w)return;try{if(w.fullScreen)w.fullScreen=false;if(w.setMaximize)w.setMaximize(false,false);if(w.quickTileMode!==undefined&&w.quickTileMode!==0)w.quickTileMode=0;}catch(e){}";

fn qdbus_quiet(bin: &str, args: &[&str]) -> bool {
    Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn run_kwin_temp_script(tag: &str, js_code: &str) -> bool {
    let Some(qdbus) = ["qdbus6", "qdbus"].into_iter().find(|b| {
        Command::new(b)
            .arg("--help")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok()
    }) else {
        return false;
    };
    let plugin = format!("ratatui_anticli_{tag}_{}", std::process::id());
    let path = std::env::temp_dir().join(format!("{plugin}.js"));
    if atomic_write_bytes(&path, js_code.as_bytes()).is_err() {
        return false;
    }
    let unload = [
        "org.kde.KWin",
        "/Scripting",
        "org.kde.kwin.Scripting.unloadScript",
        &plugin,
    ];
    let _ = qdbus_quiet(qdbus, &unload);
    let mut applied = false;
    if let Ok(out) = Command::new(qdbus)
        .args([
            "org.kde.KWin",
            "/Scripting",
            "org.kde.kwin.Scripting.loadScript",
            &path.to_string_lossy(),
            &plugin,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        && out.status.success()
    {
        let raw_id = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !raw_id.is_empty() && raw_id != "-1" {
            let cands = if raw_id.starts_with('/') {
                vec![raw_id]
            } else {
                vec![format!("/Scripting/Script{raw_id}"), format!("/{raw_id}")]
            };
            for obj in cands {
                if qdbus_quiet(qdbus, &["org.kde.KWin", &obj, "org.kde.kwin.Script.run"]) {
                    applied = true;
                    thread::sleep(Duration::from_millis(20));
                    break;
                }
            }
        }
    }
    let _ = qdbus_quiet(qdbus, &unload);
    let _ = fs::remove_file(&path);
    applied
}

fn try_kwin_resize_to_grid(
    cur_cols: u16,
    cur_rows: u16,
    target_cols: u16,
    target_lines: u16,
) -> bool {
    let bezel = if std::env::var_os("RATATUI_ANTICLI_ROUNDED_HOST").is_some() {
        16
    } else {
        0
    };
    let js = format!(
        "(function(){{{KWIN_PREAMBLE}const g=w.frameGeometry,cg=w.clientGeometry||g,decoW=Math.max(0,g.width-cg.width)+{bezel},decoH=Math.max(0,g.height-cg.height)+{bezel},cellW=Math.max(4.0,(cg.width-{bezel})/{cur_cols}),cellH=Math.max(8.0,(cg.height-{bezel})/{cur_rows}),m=workspace.clientArea(KWin.MaximizeArea,w),nw=Math.max(480,Math.min(Math.round(decoW+({target_cols})*cellW),Math.floor(m.width))),nh=Math.max(280,Math.min(Math.round(decoH+({target_lines})*cellH),Math.floor(m.height)));let nx=g.x,ny=g.y;if(nx+nw>m.x+m.width)nx=Math.max(m.x,m.x+m.width-nw);if(ny+nh>m.y+m.height)ny=Math.max(m.y,m.y+m.height-nh);w.frameGeometry={{x:nx,y:ny,width:nw,height:nh}};}})();\n"
    );
    run_kwin_temp_script("resize", &js)
}

fn try_kwin_move_by(dx_px: i32, dy_px: i32) -> bool {
    let js = format!(
        "(function(){{{KWIN_PREAMBLE}const g=w.frameGeometry,m=workspace.clientArea(KWin.MaximizeArea,w),nx=Math.round(Math.max(m.x,Math.min(g.x+({dx_px}),Math.max(m.x,m.x+m.width-g.width)))),ny=Math.round(Math.max(m.y,Math.min(g.y+({dy_px}),Math.max(m.y,m.y+m.height-g.height))));w.frameGeometry={{x:nx,y:ny,width:g.width,height:g.height}};}})();\n"
    );
    run_kwin_temp_script("move", &js)
}

pub fn read_proc_stat_cpu() -> Option<CpuTickSample> {
    parse_proc_stat_cpu(&fs::read_to_string("/proc/stat").ok()?)
}

pub fn read_proc_meminfo() -> Option<MemUsageSnapshot> {
    parse_proc_meminfo(&fs::read_to_string("/proc/meminfo").ok()?)
}
