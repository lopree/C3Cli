use crate::domain::{
    DiscoveredAgyModel, ExecutionMode, FxRatesSnapshot, clean_cli_terminal_output,
    encode_workspace_uris_json, model_display_to_agy_slug, parse_agy_models_output,
    parse_cny_fx_json,
};
use crate::runtime::antigravity_cli_dir;
use crate::runtime::ask_bridge::active_ask_sock;
use crate::runtime::json_store::{
    FX_CACHE_STORE, current_discovered_models, store_discovered_models_cache,
};
use crate::runtime::sqlite_repo::{
    default_db_path, delete_session_in_storage, has_real_conversation_db,
};
use crate::runtime::transcript_tail::{
    find_completed_planner_reply_since_in_dir, transcript_line_count_in_dir,
};
use crate::runtime::workspace_scan::extract_extra_add_dirs_from_prompt;
use rusqlite::{Connection, OpenFlags, params};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct AgyTurnOutcome {
    pub requested_session_id: String,
    pub real_conversation_id: Option<String>,
    pub response_text: Option<String>,
    pub error_message: Option<String>,
    pub custom_title: Option<String>,
    pub cancelled: bool,
}

#[derive(Debug, Clone)]
pub struct AgyTurnRequest {
    pub requested_session_id: String,
    pub ui_session_id: Option<String>,
    pub workspace_dir: String,
    pub model_display: String,
    pub exec_mode: ExecutionMode,
    pub prompt: String,
    pub custom_title: Option<String>,
    pub orchestrator_settings_json: Option<String>,
}

pub(crate) const MAX_AGY_TRANSIENT_ATTEMPTS: usize = 5;
const AGY_RETRY_BACKOFF_MS: &[u64] = &[3000, 6000, 10000, 15000];
const MAX_PERSISTENT_AGY_WORKERS: usize = 4;
pub(crate) const PERSISTENT_WORKER_IDLE_TTL: Duration = Duration::from_secs(600);
pub(crate) const COMPACT_CHECKPOINT_DONE_REPLY: &str =
    "已完成**上下文压缩检查点**（/compact），历史上下文已精简归档。";
pub(crate) const BTW_INTERNAL_WORKSPACE: &str = "/tmp/ratatui-anticli-btw";
pub(crate) const COMPANION_AGENT_NAME: &str = "progress-companion";
const BTW_RETRY_BACKOFF_MS: &[u64] = &[400];

pub type SharedChildHandle = Arc<Mutex<Child>>;
pub type TurnChildSlot = Arc<Mutex<Option<SharedChildHandle>>>;

pub(crate) fn first_slash_command_lower(prompt: &str) -> Option<String> {
    let tok = prompt.split_whitespace().next()?;
    tok.starts_with('/').then(|| tok.to_ascii_lowercase())
}
pub(crate) fn is_compact_slash_prompt(prompt: &str) -> bool {
    first_slash_command_lower(prompt).as_deref() == Some("/compact")
}
pub(crate) fn max_transient_attempts_for_prompt(prompt: &str) -> usize {
    if let Some(m) = Some(first_slash_command_lower(prompt))
        && m.as_deref().is_some_and(|c| {
            matches!(
                c,
                "/compact"
                    | "/schedule"
                    | "/plugin"
                    | "/plugins"
                    | "/permissions"
                    | "/hooks"
                    | "/agents"
                    | "/skills"
                    | "/credits"
                    | "/changelog"
                    | "/credentials"
                    | "/creds"
                    | "/feedback"
                    | "/title"
                    | "/statusline"
                    | "/projects"
                    | "/voice"
                    | "/record"
            )
        })
    {
        1
    } else {
        MAX_AGY_TRANSIENT_ATTEMPTS
    }
}

pub fn resolve_agy_binary() -> PathBuf {
    if let Some(pv) = std::env::var_os("PATH")
        && let Some(found) = std::env::split_paths(&pv)
            .map(|d| d.join("agy"))
            .find(|p| p.is_file())
    {
        return found;
    }
    if let Some(local) = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/bin/agy"))
        && local.is_file()
    {
        return local;
    }
    PathBuf::from("agy")
}

pub fn build_session_cli_args(session_id: Option<&str>, has_real: bool) -> Vec<String> {
    if has_real && let Some(cid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
        return vec!["--conversation".into(), cid.into()];
    }
    Vec::new()
}

pub fn parse_kde_default_terminal(content: &str) -> Option<String> {
    let mut in_general = false;
    for line in content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with(['#', ';']))
    {
        if line.starts_with('[') && line.ends_with(']') {
            in_general = line.eq_ignore_ascii_case("[General]");
        } else if in_general
            && let Some((k, v)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case("TerminalApplication")
            && let Some(tok) = v.split_whitespace().next()
        {
            return Some(tok.into());
        }
    }
    None
}

#[rustfmt::skip]
pub fn default_terminal_command_spec(terminal_bin: &str, workspace: &str, agy_bin: &Path, agy_args: &[String]) -> (String, Vec<String>) {
    let base = Path::new(terminal_bin).file_name().and_then(|s| s.to_str()).unwrap_or(terminal_bin).to_ascii_lowercase();
    let (pre, ws_flag, eq_ws, exec_flag): (Option<&str>, Option<&str>, bool, Option<&str>) = match base.as_str() {
        "konsole" => (None, Some("--workdir"), false, Some("-e")),
        "alacritty" => (None, Some("--working-directory"), false, Some("-e")),
        "kitty" => (None, Some("--directory"), false, None),
        "wezterm" => (Some("start"), Some("--cwd"), false, Some("--")),
        "gnome-terminal" => (None, Some("--working-directory"), true, Some("--")),
        "xfce4-terminal" => (None, Some("--working-directory"), true, Some("-x")),
        "xdg-terminal-exec" => (None, None, false, None),
        _ => (None, None, false, Some("-e")),
    };
    let mut args: Vec<String> = pre.into_iter().map(Into::into).collect();
    if !workspace.is_empty() && let Some(flag) = ws_flag {
        if eq_ws { args.push(format!("{flag}={workspace}")); } else { args.extend([flag.into(), workspace.into()]); }
    }
    if let Some(ef) = exec_flag { args.push(ef.into()); }
    args.push(agy_bin.to_string_lossy().into_owned());
    args.extend(agy_args.iter().cloned());
    (terminal_bin.into(), args)
}

#[cfg_attr(test, allow(dead_code))]
pub fn launch_session_cli_in_default_terminal(
    workspace: &str,
    agy_bin: PathBuf,
    agy_args: Vec<String>,
) {
    let ws = workspace.to_string();
    thread::spawn(move || {
        let mut cands = Vec::new();
        let mut push_u = |s: &str| {
            let t = s.trim();
            if !t.is_empty() && !cands.iter().any(|c: &String| c == t) {
                cands.push(t.to_string());
            }
        };
        if let Ok(env) = std::env::var("TERMINAL")
            && let Some(tok) = env.split_whitespace().next()
        {
            push_u(tok);
        }
        if let Some(h) = std::env::var_os("HOME")
            && let Ok(raw) = fs::read_to_string(PathBuf::from(h).join(".config/kdeglobals"))
            && let Some(t) = parse_kde_default_terminal(&raw)
        {
            push_u(&t);
        }
        #[rustfmt::skip]
        const FBS: &[&str] = &["xdg-terminal-exec", "x-terminal-emulator", "konsole", "alacritty", "kitty", "wezterm", "gnome-terminal", "xfce4-terminal", "xterm"];
        FBS.iter().for_each(|fb| push_u(fb));
        for term in cands {
            let (bin, args) = default_terminal_command_spec(&term, &ws, &agy_bin, &agy_args);
            let mut cmd = Command::new(&bin);
            cmd.args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if Path::new(&ws).is_dir() {
                cmd.current_dir(&ws);
            }
            if let Ok(mut ch) = cmd.spawn() {
                let _ = ch.wait();
                return;
            }
        }
    });
}

pub fn parse_logged_in_account_from_log(content: &str) -> Option<String> {
    let valid = |s: &str| {
        let s = s.trim();
        (5..=128).contains(&s.len())
            && !s.chars().any(char::is_whitespace)
            && s.split_once('@').is_some_and(|(l, d)| {
                !l.is_empty()
                    && !d.is_empty()
                    && !d.contains('@')
                    && d.contains('.')
                    && !d.starts_with('.')
                    && !d.ends_with('.')
            })
    };
    for line in content.lines().rev() {
        for tail in [
            line.split_once("applyAuthResult:")
                .and_then(|(_, r)| r.split_once("email="))
                .map(|(_, t)| t),
            line.split_once("authenticated successfully as ")
                .map(|(_, t)| t),
        ]
        .into_iter()
        .flatten()
        {
            let cand = tail
                .split(|c: char| matches!(c, ',' | ')' | ']') || c.is_whitespace())
                .next()
                .unwrap_or("")
                .trim();
            if valid(cand) {
                return Some(cand.into());
            }
        }
    }
    None
}

pub(crate) fn read_log_tail_for_auth(path: &Path) -> Option<String> {
    use std::io::{Seek, SeekFrom};
    const MAX: u64 = 256 * 1024;
    let len = fs::metadata(path).ok()?.len();
    if len <= MAX {
        return fs::read_to_string(path).ok();
    }
    let mut f = File::open(path).ok()?;
    let _ = f.seek(SeekFrom::Start(len - MAX));
    let mut buf = Vec::with_capacity(MAX as usize);
    f.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

pub fn detect_logged_in_account_in_dir(cli_dir: &Path) -> Option<String> {
    if let Some(email) = read_log_tail_for_auth(&cli_dir.join("cli.log"))
        .and_then(|t| parse_logged_in_account_from_log(&t))
    {
        return Some(email);
    }
    let mut files: Vec<(SystemTime, PathBuf)> = fs::read_dir(cli_dir.join("log"))
        .ok()?
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let n = p.file_name()?.to_str()?;
            (n.starts_with("cli-") && n.ends_with(".log")).then(|| {
                (
                    e.metadata()
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .unwrap_or(UNIX_EPOCH),
                    p,
                )
            })
        })
        .collect();
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    files.into_iter().take(12).find_map(|(_, p)| {
        read_log_tail_for_auth(&p).and_then(|t| parse_logged_in_account_from_log(&t))
    })
}

pub fn detect_logged_in_account() -> Option<String> {
    antigravity_cli_dir().and_then(|d| detect_logged_in_account_in_dir(&d))
}

pub(crate) fn spawn_pipe_bytes(
    pipe: Option<impl Read + Send + 'static>,
) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    })
}

pub(crate) fn run_command_output_with_timeout(
    cmd: &mut Command,
    timeout: Duration,
) -> io::Result<std::process::Output> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = spawn_with_etxtbsy_retry(cmd)?;
    let (out_h, err_h) = (
        spawn_pipe_bytes(child.stdout.take()),
        spawn_pipe_bytes(child.stderr.take()),
    );
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if started.elapsed() < timeout => thread::sleep(Duration::from_millis(10)),
            res => {
                #[cfg(unix)]
                if res.is_ok() {
                    unsafe extern "C" {
                        fn kill(pid: i32, sig: i32) -> i32;
                    }
                    let pid = child.id() as i32;
                    if pid > 0 {
                        unsafe {
                            let _ = kill(-pid, 9);
                        }
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_h.join();
                let _ = err_h.join();
                return Err(match res {
                    Err(e) => e,
                    Ok(_) => io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("外部命令执行超时（>{timeout:?}）"),
                    ),
                });
            }
        }
    };
    Ok(std::process::Output {
        status,
        stdout: out_h.join().unwrap_or_default(),
        stderr: err_h.join().unwrap_or_default(),
    })
}

pub fn detect_agy_version_with_bin(agy_bin: &Path) -> Option<String> {
    let out = run_command_output_with_timeout(
        Command::new(agy_bin).arg("--version"),
        Duration::from_secs(5),
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let s1 = clean_cli_terminal_output(&String::from_utf8_lossy(&out.stdout));
    let combined = if s1.is_empty() {
        clean_cli_terminal_output(&String::from_utf8_lossy(&out.stderr))
    } else {
        s1
    };
    let mut rest = combined.lines().next()?.trim();
    if let Some(a) = rest
        .strip_prefix("agy")
        .or_else(|| rest.strip_prefix("AGY"))
        && a.starts_with(char::is_whitespace)
    {
        rest = a.trim_start();
    }
    let ver = rest
        .trim_start_matches(['v', 'V'])
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim();
    (!ver.is_empty()).then(|| ver.into())
}

#[cfg(not(test))]
pub fn detect_agy_version() -> Option<String> {
    detect_agy_version_with_bin(&resolve_agy_binary())
}

pub(crate) fn terminate_child_process_group(child: &mut Child, graceful: bool) {
    if graceful {
        let grace_start = Instant::now();
        while grace_start.elapsed() < Duration::from_millis(120) {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let pid = child.id() as i32;
        if pid > 0 {
            if graceful {
                unsafe {
                    let _ = kill(-pid, 15);
                }
                let term_start = Instant::now();
                while term_start.elapsed() < Duration::from_millis(180) {
                    if matches!(child.try_wait(), Ok(Some(_))) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(15));
                }
            }
            unsafe {
                let _ = kill(-pid, 9);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

enum ModelsProbeError {
    Transient(String),
    Permanent(String),
}

fn run_agy_models_probe(
    agy_bin: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<Vec<DiscoveredAgyModel>, ModelsProbeError> {
    let mut cmd = Command::new(agy_bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if Path::new("/tmp").is_dir() {
        cmd.current_dir("/tmp");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = spawn_with_etxtbsy_retry(&mut cmd)
        .map_err(|e| ModelsProbeError::Permanent(format!("无法执行 agy models：{e}")))?;
    let stdout_pipe = child.stdout.take();
    let err_h = spawn_pipe_bytes(child.stderr.take());
    let (tx, rx) = mpsc::channel::<String>();
    let out_h = thread::spawn(move || {
        if let Some(pipe) = stdout_pipe {
            let mut reader = BufReader::new(pipe);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if tx.send(std::mem::take(&mut line)).is_err() {
                            break;
                        }
                    }
                }
            }
        }
    });

    let started = Instant::now();
    let mut all_stdout = String::new();
    let mut stdout_closed = false;
    let mut timed_out = false;
    loop {
        let Some(remaining) = timeout.checked_sub(started.elapsed()) else {
            timed_out = true;
            break;
        };
        match rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok(line) => {
                // Early return as soon as a complete JSON models payload arrives (avoids waiting
                // 5s for `agy`'s internal language server shutdown timeout).
                if line.trim_start().starts_with('{') {
                    let parsed = parse_agy_models_output(&line);
                    if !parsed.is_empty() {
                        drop(rx);
                        terminate_child_process_group(&mut child, true);
                        let _ = out_h.join();
                        let _ = err_h.join();
                        return Ok(parsed);
                    }
                }
                all_stdout.push_str(&line);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                stdout_closed = true;
                break;
            }
        }
    }

    if timed_out {
        drop(rx);
        terminate_child_process_group(&mut child, false);
        let _ = out_h.join();
        let stderr_bytes = err_h.join().unwrap_or_default();
        let se = String::from_utf8_lossy(&stderr_bytes);
        for raw in [all_stdout.as_str(), se.as_ref()] {
            let parsed = parse_agy_models_output(raw);
            if !parsed.is_empty() {
                return Ok(parsed);
            }
        }
        return Err(ModelsProbeError::Transient(
            "agy models 获取模型列表超时".into(),
        ));
    }

    let exit_code = if stdout_closed {
        let mut status = None;
        while started.elapsed() < timeout {
            if let Ok(Some(st)) = child.try_wait() {
                status = Some(st);
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        if status.is_none() {
            terminate_child_process_group(&mut child, false);
        }
        status.and_then(|s| s.code())
    } else {
        terminate_child_process_group(&mut child, false);
        None
    };

    let _ = out_h.join();
    let stderr_bytes = err_h.join().unwrap_or_default();
    let se = String::from_utf8_lossy(&stderr_bytes);
    for raw in [all_stdout.as_str(), se.as_ref()] {
        let parsed = parse_agy_models_output(raw);
        if !parsed.is_empty() {
            return Ok(parsed);
        }
    }
    let (r, fb) = (
        clean_cli_terminal_output(&se),
        clean_cli_terminal_output(&all_stdout),
    );
    let combined = format!("{all_stdout}\n{se}");
    let msg = if !r.is_empty() {
        r
    } else if !fb.is_empty() {
        fb
    } else {
        format!("agy --output-format json models 未返回模型列表（退出码 {exit_code:?}）")
    };
    if is_transient_agy_network_error(&combined) {
        Err(ModelsProbeError::Transient(msg))
    } else {
        Err(ModelsProbeError::Permanent(msg))
    }
}

pub fn fetch_agy_models_with_bin(agy_bin: &Path) -> Result<Vec<DiscoveredAgyModel>, String> {
    const MAX_ATTEMPTS: usize = 3;
    let timeout = if cfg!(test) {
        Duration::from_secs(5)
    } else {
        Duration::from_secs(25)
    };
    let backoff: &[Duration] = if cfg!(test) {
        &[Duration::from_millis(15), Duration::from_millis(30)]
    } else {
        &[Duration::from_millis(800), Duration::from_millis(1600)]
    };
    let mut last_err = String::new();
    for attempt in 1..=MAX_ATTEMPTS {
        match run_agy_models_probe(agy_bin, &["--output-format", "json", "models"], timeout) {
            Ok(models) => return Ok(models),
            Err(ModelsProbeError::Transient(msg)) if attempt < MAX_ATTEMPTS => {
                last_err = msg;
                thread::sleep(
                    backoff
                        .get(attempt - 1)
                        .copied()
                        .unwrap_or(Duration::from_secs(1)),
                );
            }
            Err(ModelsProbeError::Transient(msg)) | Err(ModelsProbeError::Permanent(msg)) => {
                last_err = msg;
                break;
            }
        }
    }
    Err(last_err)
}

#[cfg(not(test))]
static MODELS_REFRESH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

#[cfg(not(test))]
pub fn fetch_and_cache_agy_models() -> Result<Vec<DiscoveredAgyModel>, String> {
    if MODELS_REFRESH_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("模型列表正在后台同步中".into());
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            MODELS_REFRESH_IN_FLIGHT.store(false, Ordering::Release);
        }
    }
    let _g = Guard;
    let models = fetch_agy_models_with_bin(&resolve_agy_binary())?;
    store_discovered_models_cache(&models);
    Ok(models)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgyUpdateOutcome {
    pub ok: bool,
    pub old_version: Option<String>,
    pub new_version: Option<String>,
    pub models_synced: usize,
    pub toast_text: String,
    pub detail_message: String,
}

pub(crate) fn run_agy_update_internal(
    agy_bin: &Path,
) -> (AgyUpdateOutcome, Vec<DiscoveredAgyModel>) {
    let old_version = detect_agy_version_with_bin(agy_bin);
    let fail = |ov: Option<String>, nv: Option<String>, toast: &str, detail: String| {
        (
            AgyUpdateOutcome {
                ok: false,
                old_version: ov,
                new_version: nv,
                models_synced: 0,
                toast_text: toast.into(),
                detail_message: detail,
            },
            Vec::new(),
        )
    };
    let out = match run_command_output_with_timeout(
        Command::new(agy_bin).arg("update"),
        Duration::from_secs(120),
    ) {
        Ok(o) => o,
        Err(e) => {
            return fail(
                old_version.clone(),
                old_version,
                " ⚠ agy 更新失败：无法启动 agy 进程 ",
                format!("无法启动 `{}` 执行 `update`：{e}", agy_bin.display()),
            );
        }
    };
    let (so, se) = (
        clean_cli_terminal_output(&String::from_utf8_lossy(&out.stdout)),
        clean_cli_terminal_output(&String::from_utf8_lossy(&out.stderr)),
    );
    let cli_notes = [so.as_str(), se.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let new_version = detect_agy_version_with_bin(agy_bin).or_else(|| old_version.clone());
    if !out.status.success() {
        let ver_line = new_version
            .as_deref()
            .map_or(String::new(), |v| format!("当前 `agy` 版本：`v{v}`\n"));
        let reason = if cli_notes.is_empty() {
            format!("进程退出码 `{:?}`", out.status.code())
        } else {
            cli_notes
        };
        return fail(
            old_version,
            new_version,
            " ⚠ agy 更新失败，请查看对话区详情 ",
            format!("**`agy update` 执行失败**\n{ver_line}详情：\n{reason}"),
        );
    }

    let (models, models_err) =
        fetch_agy_models_with_bin(agy_bin).map_or_else(|e| (Vec::new(), Some(e)), |l| (l, None));
    let n = models.len();
    let changed = matches!((&old_version, &new_version), (Some(o), Some(nv)) if o != nv)
        || (old_version.is_none() && new_version.is_some());
    let ver_summary = match (&old_version, &new_version) {
        (Some(o), Some(nv)) if o != nv => format!("已从 `v{o}` 升级至 **`v{nv}`**"),
        (_, Some(nv)) => format!("已是最新版本 **`v{nv}`**"),
        _ => "检查完成".into(),
    };
    let toast_text = match (changed, &new_version) {
        (true, Some(v)) => format!(" ✓ agy 已更新至 v{v}（同步 {n} 款模型） "),
        (false, Some(v)) => format!(" ✓ agy 已是最新版本 v{v}（同步 {n} 款模型） "),
        _ => format!(" ✓ agy 更新完成（同步 {n} 款模型） "),
    };
    let mut lines = vec![format!("**`agy CLI` 更新结果**：{ver_summary}")];
    if n > 0 {
        lines.push(format!(
            "- 模型目录已动态同步：共 **{n}** 个可用模型挡位（可在设置/顶部模型列表直接切换）"
        ));
    } else if let Some(err) = models_err {
        lines.push(format!("- 模型列表未能自动刷新（已保留缓存目录）：{err}"));
    }
    if !cli_notes.is_empty() {
        lines.push(format!("- `agy update` 输出：\n```\n{cli_notes}\n```"));
    }
    (
        AgyUpdateOutcome {
            ok: true,
            old_version,
            new_version,
            models_synced: n,
            toast_text,
            detail_message: lines.join("\n"),
        },
        models,
    )
}

#[cfg(test)]
pub fn run_agy_update_with_bin(agy_bin: &Path) -> AgyUpdateOutcome {
    run_agy_update_internal(agy_bin).0
}

pub fn run_agy_update() -> AgyUpdateOutcome {
    let (outcome, models) = run_agy_update_internal(&resolve_agy_binary());
    if !models.is_empty() {
        store_discovered_models_cache(&models);
    }
    outcome
}

#[rustfmt::skip]
pub(crate) fn is_transient_agy_network_error(raw: &str) -> bool {
    const NON_RETRY: &[&str] = &[
        "quota",
        "non_retryable_quota_exceeded",
        "rate limit",
        "429",
        "unauthenticated",
        "not logged into",
        "permission denied",
        "permission_denied",
        "run /logout to sign in with another account",
        "not available in print mode",
        "invalid_argument",
        "invalid argument",
    ];
    const TRANSIENT: &[&str] = &[
        ": eof", "unexpected eof", "connection reset by peer", "connection reset", "connection refused",
        "tls handshake timeout", "timeout awaiting response headers", "stream idle timeout", "i/o timeout",
        "temporary failure", "network is unreachable", "http2: client connection lost", "server closed idle connection",
        "broken pipe", "interrupted before the response finished", "service is currently unavailable",
        "code 503", "502 bad gateway", "504 gateway timeout",
    ];
    let lower = raw.to_ascii_lowercase();
    if NON_RETRY.iter().any(|m| lower.contains(m)) { return false; }
    TRANSIENT.iter().any(|m| lower.contains(m))
        || lower.trim().ends_with("eof")
        || (lower.contains("context deadline exceeded") && ["https://", "request failed", "stream idle timeout"].iter().any(|m| lower.contains(m)))
}

fn retry_backoff_sleep(
    attempt: usize,
    max_attempts: usize,
    backoff: &[u64],
    default_ms: u64,
    cancel: &AtomicBool,
) -> bool {
    if attempt >= max_attempts || cancel.load(Ordering::Acquire) {
        return false;
    }
    let ms = backoff
        .get(attempt - 1)
        .or_else(|| backoff.last())
        .copied()
        .unwrap_or(default_ms);
    sleep_cancellable(Duration::from_millis(ms), cancel)
}

pub(crate) fn sleep_cancellable(total: Duration, cancel_flag: &AtomicBool) -> bool {
    let mut elapsed = Duration::ZERO;
    while elapsed < total {
        if cancel_flag.load(Ordering::Acquire) {
            return false;
        }
        let step = (total - elapsed).min(Duration::from_millis(50));
        thread::sleep(step);
        elapsed += step;
    }
    !cancel_flag.load(Ordering::Acquire)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StreamJsonEvent {
    Init {
        conversation_id: Option<String>,
    },
    StepDelta {
        conversation_id: Option<String>,
        text_delta: Option<String>,
    },
    ErrorNotice {
        message: String,
    },
    Result {
        conversation_id: Option<String>,
        status_ok: bool,
        response: Option<String>,
        error: Option<String>,
        finished_reason: Option<String>,
    },
}

pub(crate) fn encode_stream_json_user_prompt(prompt: &str) -> String {
    format!(
        "{}\n",
        serde_json::json!({ "event": "user", "message": { "role": "user", "content": prompt } })
    )
}
pub(crate) fn extract_cid_from_json(obj: &serde_json::Value) -> Option<String> {
    obj.get("conversation_id")
        .or_else(|| obj.get("session_id"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(Into::into)
}
pub(crate) fn extract_stream_error_text(v: &serde_json::Value) -> Option<String> {
    v.as_str()
        .or_else(|| v.get("message").and_then(|m| m.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Into::into)
}

pub(crate) fn format_agy_command_fallback(cmd_val: &serde_json::Value) -> Option<String> {
    let name = cmd_val
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let data = cmd_val.get("data");
    match name {
        "compact" => return Some(COMPACT_CHECKPOINT_DONE_REPLY.into()),
        "agents"
            if data
                .and_then(|d| d.get("agents")?.as_array())
                .is_none_or(Vec::is_empty) =>
        {
            return Some("当前未配置自定义子智能体（/agents 为空）。".into());
        }
        "hooks"
            if data
                .and_then(|d| serde_json::to_string_pretty(d).ok())
                .as_deref()
                == Some("{}") =>
        {
            return Some("当前未配置自定义生命周期 Hooks。".into());
        }
        _ => {}
    }
    if let Some(d) = data.filter(|d| !d.is_null())
        && let Ok(pretty) = serde_json::to_string_pretty(d)
        && !pretty.is_empty()
    {
        return Some(format!("命令 `/{name}` 执行结果：\n```json\n{pretty}\n```"));
    }
    (!name.is_empty()).then(|| format!("命令 `/{name}` 已执行完成。"))
}

pub(crate) fn parse_stream_json_line(line: &str) -> Option<StreamJsonEvent> {
    let val = serde_json::from_str::<serde_json::Value>(line.trim()).ok()?;
    let event = val.get("event")?.as_str()?;
    let top_cid = extract_cid_from_json(&val);
    match event {
        "init" => Some(StreamJsonEvent::Init {
            conversation_id: top_cid,
        }),
        "step_update" => {
            let su = val.get("step_update").unwrap_or(&val);
            let text_delta = su
                .get("text_delta")
                .or_else(|| su.get("textDelta"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(Into::into);
            Some(StreamJsonEvent::StepDelta {
                conversation_id: extract_cid_from_json(su).or(top_cid),
                text_delta,
            })
        }
        "error" => {
            let msg = val
                .get("error")
                .and_then(extract_stream_error_text)
                .or_else(|| val.get("message").and_then(extract_stream_error_text))?;
            Some(StreamJsonEvent::ErrorNotice { message: msg })
        }
        "result" => {
            let res = val.get("result").unwrap_or(&val);
            let cid = extract_cid_from_json(res).or(top_cid).or_else(|| {
                res.get("transcript_path")?
                    .as_str()
                    .and_then(extract_uuid_from_transcript_path)
            });
            let response = res
                .get("response")
                .or_else(|| res.get("text"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(Into::into)
                .or_else(|| res.get("command").and_then(format_agy_command_fallback));
            let error = res
                .get("error")
                .and_then(extract_stream_error_text)
                .or_else(|| val.get("error").and_then(extract_stream_error_text));
            let finished_reason = res
                .get("finished_reason")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(Into::into);
            let st = res.get("status").and_then(|v| v.as_str()).unwrap_or("");
            let status_ok = (st.eq_ignore_ascii_case("OK")
                || st.eq_ignore_ascii_case("SUCCESS")
                || (st.is_empty() && error.is_none()))
                && error.is_none()
                && finished_reason.as_deref() != Some("error");
            Some(StreamJsonEvent::Result {
                conversation_id: cid,
                status_ok,
                response,
                error,
                finished_reason,
            })
        }
        _ => None,
    }
}

type StreamResultTuple = (bool, Option<String>, Option<String>, Option<String>);

#[derive(Default)]
struct StreamJsonAcc {
    conv_id: Option<String>,
    streamed: String,
    err_notice: Option<String>,
    result: Option<StreamResultTuple>,
}

impl StreamJsonAcc {
    fn feed(&mut self, line: &str) -> bool {
        match parse_stream_json_line(line) {
            Some(StreamJsonEvent::Init {
                conversation_id: Some(c),
            }) => self.conv_id = Some(c),
            Some(StreamJsonEvent::StepDelta {
                conversation_id,
                text_delta,
            }) => {
                if let Some(c) = conversation_id {
                    self.conv_id = Some(c);
                }
                if let Some(d) = text_delta {
                    self.streamed.push_str(&d);
                }
            }
            Some(StreamJsonEvent::ErrorNotice { message }) => self.err_notice = Some(message),
            Some(StreamJsonEvent::Result {
                conversation_id,
                status_ok,
                response,
                error,
                finished_reason,
            }) => {
                if let Some(c) = conversation_id {
                    self.conv_id = Some(c);
                }
                self.result = Some((status_ok, response, error, finished_reason));
                return true;
            }
            _ => {}
        }
        false
    }
}

fn apply_common_agy_args(cmd: &mut Command, model_slug: Option<&str>, settings_json: Option<&str>) {
    if let Some(slug) = model_slug {
        cmd.arg("--model").arg(slug);
    }
    if let Some(sj) = settings_json.filter(|s| !s.trim().is_empty()) {
        cmd.arg("--settings").arg(sj);
    }
}

enum WorkerStdoutMsg {
    Line(String),
    Eof,
}

pub(crate) struct PersistentAgyWorker {
    pub(crate) child: SharedChildHandle,
    stdin: Option<ChildStdin>,
    stdout_rx: Receiver<WorkerStdoutMsg>,
    stderr_lines: Arc<Mutex<VecDeque<String>>>,
    conversation_id: Option<String>,
    workspace_dir: String,
    allowed_dirs: HashSet<PathBuf>,
    model_slug: Option<String>,
    settings_override_json: Option<String>,
    exec_mode: ExecutionMode,
    pub(crate) last_used: Instant,
}

#[cfg(target_os = "linux")]
pub(crate) fn attach_linux_parent_death_signal(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    unsafe extern "C" {
        fn prctl(option: i32, arg2: usize, arg3: usize, arg4: usize, arg5: usize) -> i32;
        fn getppid() -> i32;
        fn raise(sig: i32) -> i32;
    }
    let expected_ppid = std::process::id() as i32;
    // SAFETY: post-fork pre_exec invokes only async-signal-safe syscalls.
    unsafe {
        cmd.pre_exec(move || {
            if prctl(1, 15, 0, 0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            if getppid() != expected_ppid {
                let _ = raise(15);
            }
            Ok(())
        });
    }
}
#[cfg(not(target_os = "linux"))]
pub(crate) fn attach_linux_parent_death_signal(_: &mut Command) {}

type SpawnJob = (Command, mpsc::SyncSender<io::Result<Child>>);
static PDEATHSIG_SPAWNER: OnceLock<Mutex<mpsc::Sender<SpawnJob>>> = OnceLock::new();

pub(crate) fn spawn_child_with_parent_death_sig(cmd: Command) -> io::Result<Child> {
    let spawner = PDEATHSIG_SPAWNER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<SpawnJob>();
        let _ = thread::Builder::new()
            .name("anticli-proc-spawner".into())
            .spawn(move || {
                while let Ok((mut c, rtx)) = rx.recv() {
                    attach_linux_parent_death_signal(&mut c);
                    let _ = rtx.send(spawn_with_etxtbsy_retry(&mut c));
                }
            });
        Mutex::new(tx)
    });
    let (rtx, rrx) = mpsc::sync_channel(1);
    let send_res = spawner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .send((cmd, rtx));
    match send_res {
        Ok(()) => rrx
            .recv()
            .unwrap_or_else(|_| Err(io::Error::other("spawner thread disconnected"))),
        Err(mpsc::SendError((mut fb, _))) => {
            attach_linux_parent_death_signal(&mut fb);
            spawn_with_etxtbsy_retry(&mut fb)
        }
    }
}

#[cfg(not(test))]
pub fn run_agy_subcommand_cli(args: &[&str], timeout: Duration) -> Result<String, String> {
    run_agy_subcommand_with_bin(&resolve_agy_binary(), args, timeout)
}

pub(crate) fn run_agy_subcommand_with_bin(
    agy_bin: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<String, String> {
    let mut cmd = Command::new(agy_bin);
    cmd.args(args);
    if Path::new("/tmp").is_dir() {
        cmd.current_dir("/tmp");
    }
    let out = run_command_output_with_timeout(&mut cmd, timeout)
        .map_err(|e| format!("无法执行 `agy {}`：{e}", args.join(" ")))?;
    let stdout = clean_cli_terminal_output(&String::from_utf8_lossy(&out.stdout));
    let stderr = clean_cli_terminal_output(&String::from_utf8_lossy(&out.stderr));
    if out.status.success() {
        Ok(if !stdout.is_empty() { stdout } else { stderr })
    } else {
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("退出码 {:?}", out.status.code())
        };
        Err(detail)
    }
}

pub(crate) fn spawn_with_etxtbsy_retry(cmd: &mut Command) -> io::Result<Child> {
    for attempt in 1..=6u64 {
        match cmd.spawn() {
            Ok(ch) => return Ok(ch),
            Err(e)
                if e.kind() == io::ErrorKind::ExecutableFileBusy
                    || e.raw_os_error() == Some(26) =>
            {
                thread::sleep(Duration::from_millis(8 * attempt));
            }
            Err(e) => return Err(e),
        }
    }
    cmd.spawn()
}

impl PersistentAgyWorker {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn(
        agy_bin: &Path,
        conversation_id: Option<&str>,
        ui_session_id: Option<&str>,
        workspace_dir: &str,
        extra_dirs: &[PathBuf],
        model_slug: Option<&str>,
        exec_mode: ExecutionMode,
        settings_override_json: Option<&str>,
    ) -> Result<Self, String> {
        let mut cmd = Command::new(agy_bin);
        let mut allowed_dirs = HashSet::new();
        if Path::new(workspace_dir).is_dir() {
            cmd.current_dir(workspace_dir)
                .arg("--add-dir")
                .arg(workspace_dir);
            allowed_dirs.insert(PathBuf::from(workspace_dir));
        }
        for d in extra_dirs {
            cmd.arg("--add-dir").arg(d);
            allowed_dirs.insert(d.clone());
        }
        if let Some(cid) = conversation_id {
            cmd.arg("--conversation").arg(cid);
        }
        apply_common_agy_args(&mut cmd, model_slug, settings_override_json);
        if let Some(sock) = active_ask_sock() {
            cmd.env("RATATUI_ANTICLI_ASK_SOCK", sock);
            if let Some(sid) = ui_session_id.filter(|s| !s.trim().is_empty()) {
                cmd.env("RATATUI_ANTICLI_SESSION_ID", sid);
            }
        }
        cmd.args([
            "--dangerously-skip-permissions",
            "--mode",
            exec_mode.as_agy_flag(),
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

        let mut child = spawn_child_with_parent_death_sig(cmd)
            .map_err(|e| format!("无法启动 `agy` 常驻命令行进程：{e}"))?;
        let (stdin, stdout_pipe, stderr_pipe) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let (stdout_tx, stdout_rx) = mpsc::channel();
        thread::spawn(move || {
            if let Some(p) = stdout_pipe {
                for line in BufReader::new(p).lines().map_while(Result::ok) {
                    if stdout_tx.send(WorkerStdoutMsg::Line(line)).is_err() {
                        return;
                    }
                }
            }
            let _ = stdout_tx.send(WorkerStdoutMsg::Eof);
        });
        let stderr_lines = Arc::new(Mutex::new(VecDeque::new()));
        let sb = Arc::clone(&stderr_lines);
        thread::spawn(move || {
            if let Some(p) = stderr_pipe {
                for line in BufReader::new(p).lines().map_while(Result::ok) {
                    let t = line.trim();
                    if !t.is_empty() {
                        let mut g = sb.lock().unwrap_or_else(|e| e.into_inner());
                        if g.len() >= 64 {
                            g.pop_front();
                        }
                        g.push_back(t.into());
                    }
                }
            }
        });
        Ok(Self {
            child: Arc::new(Mutex::new(child)),
            stdin,
            stdout_rx,
            stderr_lines,
            conversation_id: conversation_id.map(Into::into),
            workspace_dir: workspace_dir.into(),
            allowed_dirs,
            model_slug: model_slug.map(Into::into),
            settings_override_json: settings_override_json.map(Into::into),
            exec_mode,
            last_used: Instant::now(),
        })
    }

    fn is_alive(&self) -> bool {
        matches!(
            self.child
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .try_wait(),
            Ok(None)
        )
    }
    fn is_compatible(
        &self,
        ws: &str,
        extra: &[PathBuf],
        slug: Option<&str>,
        mode: ExecutionMode,
        sj: Option<&str>,
    ) -> bool {
        self.workspace_dir == ws
            && self.model_slug.as_deref() == slug
            && self.settings_override_json.as_deref() == sj
            && self.exec_mode == mode
            && extra.iter().all(|d| self.allowed_dirs.contains(d))
    }
    fn drain_stale_stdout_ok(&self) -> bool {
        while let Ok(msg) = self.stdout_rx.try_recv() {
            if matches!(msg, WorkerStdoutMsg::Eof) {
                return false;
            }
        }
        self.is_alive()
    }
    fn clear_stderr(&self) {
        self.stderr_lines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
    fn stderr_snapshot(&self) -> String {
        self.stderr_lines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub(crate) fn shutdown(&mut self) -> Option<i32> {
        drop(self.stdin.take());
        let mut g = self.child.lock().unwrap_or_else(|e| e.into_inner());
        for _ in 0..3 {
            match g.try_wait() {
                Ok(Some(st)) => return st.code(),
                Ok(None) => thread::sleep(Duration::from_millis(15)),
                Err(_) => return None,
            }
        }
        let _ = g.kill();
        g.wait().ok().and_then(|st| st.code())
    }
}
impl Drop for PersistentAgyWorker {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

static PERSISTENT_AGY_POOL: OnceLock<Mutex<HashMap<String, PersistentAgyWorker>>> = OnceLock::new();
pub(crate) fn persistent_agy_pool() -> &'static Mutex<HashMap<String, PersistentAgyWorker>> {
    PERSISTENT_AGY_POOL.get_or_init(|| Mutex::new(HashMap::new()))
}
fn shutdown_workers(workers: Vec<PersistentAgyWorker>) {
    for mut w in workers {
        let _ = w.shutdown();
    }
}
fn remove_matching_workers(
    pool: &mut HashMap<String, PersistentAgyWorker>,
    pred: impl Fn(&PersistentAgyWorker) -> bool,
) -> (Vec<String>, Vec<PersistentAgyWorker>) {
    let keys: Vec<String> = pool
        .iter()
        .filter(|(_, w)| pred(w))
        .map(|(k, _)| k.clone())
        .collect();
    let (mut ids, mut ws) = (
        Vec::with_capacity(keys.len()),
        Vec::with_capacity(keys.len()),
    );
    for k in keys {
        if let Some(w) = pool.remove(&k) {
            ids.push(k);
            ws.push(w);
        }
    }
    (ids, ws)
}

pub(crate) fn has_alive_persistent_agy_worker(session_id: &str) -> bool {
    let mut dead = None;
    let alive = {
        let mut pool = persistent_agy_pool()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match pool.get(session_id) {
            Some(w) if w.is_alive() => true,
            Some(_) => {
                dead = pool.remove(session_id);
                false
            }
            None => false,
        }
    };
    if let Some(mut w) = dead {
        let _ = w.shutdown();
    }
    alive
}

pub(crate) fn take_compatible_persistent_worker(
    sid: &str,
    ws: &str,
    extra: &[PathBuf],
    slug: Option<&str>,
    mode: ExecutionMode,
    sj: Option<&str>,
) -> Option<PersistentAgyWorker> {
    let (chosen, mut to_kill) = {
        let mut pool = persistent_agy_pool()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let (_, mut stale) = remove_matching_workers(&mut pool, |w| {
            now.duration_since(w.last_used) >= PERSISTENT_WORKER_IDLE_TTL || !w.is_alive()
        });
        let chosen = match pool.remove(sid) {
            Some(w) if w.is_compatible(ws, extra, slug, mode, sj) && w.drain_stale_stdout_ok() => {
                Some(w)
            }
            Some(w) => {
                stale.push(w);
                None
            }
            None => None,
        };
        (chosen, stale)
    };
    shutdown_workers(std::mem::take(&mut to_kill));
    chosen
}

pub(crate) fn return_persistent_worker(conv_id: String, mut worker: PersistentAgyWorker) {
    if conv_id.trim().is_empty() || !worker.is_alive() {
        let _ = worker.shutdown();
        return;
    }
    worker.conversation_id = Some(conv_id.clone());
    worker.last_used = Instant::now();
    let mut to_kill = Vec::new();
    {
        let mut pool = persistent_agy_pool()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = pool.remove(&conv_id) {
            to_kill.push(prev);
        }
        while pool.len() >= MAX_PERSISTENT_AGY_WORKERS {
            let Some(old) = pool
                .iter()
                .min_by_key(|(_, w)| w.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(ev) = pool.remove(&old) {
                to_kill.push(ev);
            }
        }
        pool.insert(conv_id, worker);
    }
    shutdown_workers(to_kill);
}

pub(crate) fn alive_worker_ids_in_pool(
    pool_mutex: &Mutex<HashMap<String, PersistentAgyWorker>>,
) -> HashSet<String> {
    let (ids, dead) = {
        let mut pool = pool_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let (_, dead) = remove_matching_workers(&mut pool, |w| !w.is_alive());
        (pool.keys().cloned().collect(), dead)
    };
    shutdown_workers(dead);
    ids
}
pub fn alive_persistent_agy_worker_ids() -> HashSet<String> {
    alive_worker_ids_in_pool(persistent_agy_pool())
}
pub(crate) fn reap_expired_workers_in_pool(
    pool_mutex: &Mutex<HashMap<String, PersistentAgyWorker>>,
    ttl: Duration,
) -> Vec<String> {
    let (ids, stale) = {
        let mut pool = pool_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        remove_matching_workers(&mut pool, |w| {
            now.duration_since(w.last_used) >= ttl || !w.is_alive()
        })
    };
    shutdown_workers(stale);
    ids
}
pub fn reap_expired_persistent_agy_workers() -> Vec<String> {
    reap_expired_workers_in_pool(persistent_agy_pool(), PERSISTENT_WORKER_IDLE_TTL)
}
pub fn evict_persistent_agy_worker(session_id: &str) {
    let removed = persistent_agy_pool()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(session_id);
    if let Some(mut w) = removed {
        let _ = w.shutdown();
    }
}
pub fn shutdown_all_persistent_agy_workers() {
    let drained: Vec<_> = persistent_agy_pool()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, w)| w)
        .collect();
    shutdown_workers(drained);
}

struct TurnCompletion {
    status_ok: bool,
    parsed_conv_id: Option<String>,
    parsed_response: Option<String>,
    raw_err: String,
}

enum SingleAgyAttempt {
    Cancelled,
    ProcessError(String),
    Completed(TurnCompletion),
}

enum WorkerTurnExec {
    Cancelled,
    StaleWarmPipe,
    WriteError(String),
    Finished(TurnCompletion),
}

fn finish_worker_exec(
    mut w: PersistentAgyWorker,
    exec: WorkerTurnExec,
) -> (SingleAgyAttempt, Option<PersistentAgyWorker>) {
    match exec {
        WorkerTurnExec::Cancelled => {
            let _ = w.shutdown();
            (SingleAgyAttempt::Cancelled, None)
        }
        WorkerTurnExec::StaleWarmPipe => {
            let _ = w.shutdown();
            (
                SingleAgyAttempt::ProcessError("`agy` 常驻管道意外关闭".into()),
                None,
            )
        }
        WorkerTurnExec::WriteError(m) => {
            let _ = w.shutdown();
            (SingleAgyAttempt::ProcessError(m), None)
        }
        WorkerTurnExec::Finished(done) => {
            let kept = if done.status_ok {
                Some(w)
            } else {
                let _ = w.shutdown();
                None
            };
            (SingleAgyAttempt::Completed(done), kept)
        }
    }
}

fn execute_turn_on_worker(
    worker: &mut PersistentAgyWorker,
    was_warm: bool,
    prompt: &str,
    cancel_flag: &AtomicBool,
    child_slot: &TurnChildSlot,
) -> WorkerTurnExec {
    if cancel_flag.load(Ordering::Acquire) {
        return WorkerTurnExec::Cancelled;
    }
    worker.clear_stderr();
    *child_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&worker.child));
    let payload = encode_stream_json_user_prompt(prompt);
    let write_res = worker
        .stdin
        .as_mut()
        .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "persistent agy stdin closed"))
        .and_then(|s| s.write_all(payload.as_bytes()).and_then(|()| s.flush()));
    if let Err(err) = write_res {
        *child_slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
        return if cancel_flag.load(Ordering::Acquire) {
            WorkerTurnExec::Cancelled
        } else if was_warm {
            WorkerTurnExec::StaleWarmPipe
        } else {
            WorkerTurnExec::WriteError(format!("向 `agy` 常驻管道写入请求失败：{err}"))
        };
    }

    let mut acc = StreamJsonAcc {
        conv_id: worker.conversation_id.clone(),
        ..Default::default()
    };
    loop {
        if cancel_flag.load(Ordering::Acquire) {
            *child_slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return WorkerTurnExec::Cancelled;
        }
        match worker.stdout_rx.recv_timeout(Duration::from_millis(40)) {
            Ok(WorkerStdoutMsg::Line(line)) if acc.feed(&line) => break,
            Ok(WorkerStdoutMsg::Line(_)) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Ok(WorkerStdoutMsg::Eof) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    *child_slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if cancel_flag.load(Ordering::Acquire) {
        return WorkerTurnExec::Cancelled;
    }
    let streamed_opt = (!acc.streamed.trim().is_empty()).then_some(acc.streamed);
    match acc.result {
        None => {
            if was_warm && streamed_opt.is_none() && acc.err_notice.is_none() {
                return WorkerTurnExec::StaleWarmPipe;
            }
            let code = worker.shutdown();
            let se = worker.stderr_snapshot();
            let raw_err = acc
                .err_notice
                .or_else(|| (!se.is_empty()).then_some(se))
                .unwrap_or_else(|| format!("agy 常驻流提前结束，退出码 {code:?}"));
            WorkerTurnExec::Finished(TurnCompletion {
                status_ok: false,
                parsed_conv_id: acc.conv_id,
                parsed_response: streamed_opt,
                raw_err,
            })
        }
        Some((status_ok, response, error, finished_reason)) => {
            let se = if status_ok {
                String::new()
            } else {
                worker.stderr_snapshot()
            };
            let raw_err = error
                .or(acc.err_notice)
                .or_else(|| (!se.is_empty()).then_some(se))
                .or_else(|| {
                    finished_reason.map(|f| format!("agy stream-json 以 finished_reason={f} 结束"))
                })
                .unwrap_or_else(|| "agy stream-json 未返回成功状态".into());
            WorkerTurnExec::Finished(TurnCompletion {
                status_ok,
                parsed_conv_id: acc.conv_id,
                parsed_response: response.or(streamed_opt),
                raw_err,
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_agy_turn_once(
    agy_bin: &Path,
    session_id: &str,
    ui_session_id: &str,
    resume_existing: bool,
    workspace_dir: &str,
    extra_dirs: &[PathBuf],
    model_slug: Option<&str>,
    exec_mode: ExecutionMode,
    settings_json: Option<&str>,
    prompt: &str,
    cancel_flag: &AtomicBool,
    child_slot: &TurnChildSlot,
) -> (SingleAgyAttempt, Option<PersistentAgyWorker>) {
    if cancel_flag.load(Ordering::Acquire) {
        return (SingleAgyAttempt::Cancelled, None);
    }
    if let Some(mut warm) = take_compatible_persistent_worker(
        session_id,
        workspace_dir,
        extra_dirs,
        model_slug,
        exec_mode,
        settings_json,
    ) {
        let exec = execute_turn_on_worker(&mut warm, true, prompt, cancel_flag, child_slot);
        if matches!(exec, WorkerTurnExec::StaleWarmPipe) {
            let _ = warm.shutdown();
        } else {
            return finish_worker_exec(warm, exec);
        }
    }
    let mut fresh = match PersistentAgyWorker::spawn(
        agy_bin,
        resume_existing.then_some(session_id),
        Some(ui_session_id),
        workspace_dir,
        extra_dirs,
        model_slug,
        exec_mode,
        settings_json,
    ) {
        Ok(w) => w,
        Err(msg) => return (SingleAgyAttempt::ProcessError(msg), None),
    };
    let exec = execute_turn_on_worker(&mut fresh, false, prompt, cancel_flag, child_slot);
    finish_worker_exec(fresh, exec)
}

pub fn run_agy_turn_cancellable(
    req: AgyTurnRequest,
    cancel_flag: Arc<AtomicBool>,
    child_slot: TurnChildSlot,
) -> AgyTurnOutcome {
    run_agy_turn_cancellable_with_options(
        req,
        &resolve_agy_binary(),
        AGY_RETRY_BACKOFF_MS,
        true,
        cancel_flag,
        child_slot,
    )
}
pub(crate) fn run_agy_turn_cancellable_with_options(
    req: AgyTurnRequest,
    agy_bin: &Path,
    backoff: &[u64],
    allow_db: bool,
    cancel_flag: Arc<AtomicBool>,
    child_slot: TurnChildSlot,
) -> AgyTurnOutcome {
    let cli_dir = allow_db.then(antigravity_cli_dir).flatten();
    run_agy_turn_cancellable_in_dir(
        req,
        agy_bin,
        backoff,
        allow_db,
        cli_dir.as_deref(),
        cancel_flag,
        child_slot,
    )
}

pub(crate) fn run_agy_turn_cancellable_in_dir(
    req: AgyTurnRequest,
    agy_bin: &Path,
    retry_backoff_ms: &[u64],
    allow_db_lookup: bool,
    transcript_base_dir: Option<&Path>,
    cancel_flag: Arc<AtomicBool>,
    child_slot: TurnChildSlot,
) -> AgyTurnOutcome {
    let AgyTurnRequest {
        requested_session_id,
        ui_session_id,
        workspace_dir,
        model_display,
        exec_mode,
        prompt,
        custom_title,
        orchestrator_settings_json,
    } = req;
    let ask_ui_sid = ui_session_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&requested_session_id)
        .to_string();
    let initial_resume = allow_db_lookup && has_real_conversation_db(&requested_session_id);
    let mut cur_sid = requested_session_id.clone();
    let extra_dirs = extract_extra_add_dirs_from_prompt(&prompt, &workspace_dir);
    let model_slug = model_display_to_agy_slug(&model_display);
    let max_attempts = max_transient_attempts_for_prompt(&prompt);
    let mk_out = |cid, resp, err, ct, canc| AgyTurnOutcome {
        requested_session_id: requested_session_id.clone(),
        real_conversation_id: cid,
        response_text: resp,
        error_message: err,
        custom_title: ct,
        cancelled: canc,
    };

    for attempt in 1..=max_attempts {
        let baseline = transcript_base_dir.map_or(0, |d| transcript_line_count_in_dir(d, &cur_sid));
        let resume = initial_resume
            || cur_sid != requested_session_id
            || (allow_db_lookup && has_real_conversation_db(&cur_sid));
        let (res, kept) = run_agy_turn_once(
            agy_bin,
            &cur_sid,
            &ask_ui_sid,
            resume,
            &workspace_dir,
            &extra_dirs,
            model_slug.as_deref(),
            exec_mode,
            orchestrator_settings_json.as_deref(),
            &prompt,
            &cancel_flag,
            &child_slot,
        );
        match res {
            SingleAgyAttempt::Cancelled => {
                if let Some(mut w) = kept {
                    let _ = w.shutdown();
                }
                return mk_out(None, None, None, custom_title, true);
            }
            SingleAgyAttempt::ProcessError(msg) => {
                if let Some(mut w) = kept {
                    let _ = w.shutdown();
                }
                return mk_out(
                    (cur_sid != requested_session_id).then_some(cur_sid),
                    None,
                    Some(msg),
                    custom_title,
                    false,
                );
            }
            SingleAgyAttempt::Completed(TurnCompletion {
                status_ok,
                parsed_conv_id,
                parsed_response,
                raw_err,
            }) => {
                if let Some(cid) = parsed_conv_id {
                    cur_sid = cid;
                }
                let final_cid = if cur_sid != requested_session_id {
                    Some(cur_sid.clone())
                } else if allow_db_lookup && !initial_resume {
                    lookup_latest_real_session_id_for_workspace(&workspace_dir)
                } else {
                    None
                };
                let resolved = final_cid.clone().unwrap_or_else(|| cur_sid.clone());
                let find_reply = || {
                    transcript_base_dir.and_then(|d| {
                        find_completed_planner_reply_since_in_dir(d, &resolved, baseline, &prompt)
                    })
                };
                if status_ok {
                    if let Some(mut w) = kept {
                        if cancel_flag.load(Ordering::Acquire) {
                            let _ = w.shutdown();
                            return mk_out(None, None, None, custom_title, true);
                        }
                        return_persistent_worker(resolved.clone(), w);
                    }
                    return mk_out(
                        final_cid,
                        parsed_response.or_else(find_reply),
                        None,
                        custom_title,
                        false,
                    );
                }
                if let Some(mut w) = kept {
                    let _ = w.shutdown();
                }
                if let Some(completed) = find_reply() {
                    return mk_out(
                        final_cid,
                        parsed_response.or(Some(completed)),
                        None,
                        custom_title,
                        false,
                    );
                }
                if attempt < max_attempts && is_transient_agy_network_error(&raw_err) {
                    if !retry_backoff_sleep(
                        attempt,
                        max_attempts,
                        retry_backoff_ms,
                        1500,
                        &cancel_flag,
                    ) {
                        return mk_out(None, None, None, custom_title, true);
                    }
                    continue;
                }
                return mk_out(
                    final_cid,
                    None,
                    Some(humanize_agy_error_with_attempts(&raw_err, attempt)),
                    custom_title,
                    false,
                );
            }
        }
    }
    unreachable!("MAX_AGY_TRANSIENT_ATTEMPTS loop always returns")
}

pub(crate) fn extract_uuid_from_transcript_path(path_str: &str) -> Option<String> {
    let after = path_str.split_once("/brain/")?.1;
    let uuid = after.split('/').next()?;
    (uuid.len() >= 8).then(|| uuid.into())
}

pub(crate) fn lookup_latest_real_session_id_for_workspace(workspace: &str) -> Option<String> {
    let conn = Connection::open_with_flags(
        default_db_path()?,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    conn.query_row(
        "SELECT conversation_id FROM conversation_summaries WHERE workspace_uris = ?1 AND (source IS NULL OR source != 'ratatui-anticli') ORDER BY last_modified_time DESC LIMIT 1",
        params![encode_workspace_uris_json(workspace)],
        |r| r.get::<_, String>(0),
    )
    .ok()
}

pub(crate) fn humanize_agy_error_with_attempts(raw: &str, attempts: usize) -> String {
    let lower = raw.to_ascii_lowercase();
    let head = raw.lines().next().unwrap_or(raw);
    if ["lock", "already open", "in use", "presence"]
        .iter()
        .any(|k| lower.contains(k))
    {
        return format!(
            "该会话当前正在另一个终端的 `agy` 窗口中打开运行（会话锁占用中）。\n\
             你可以切换到左侧其他会话发消息、右键工作区选择「新增会话」，或先退出占用该会话的另一个 `agy` 窗口。\n\n底层信息：`{head}`"
        );
    }
    if is_transient_agy_network_error(raw) {
        let sum = if attempts <= 1 {
            "网络流式请求被本地代理或远端连接中断（执行 1 次时遇到 EOF / 连接断开，系统指令未自动重发以避免重复执行）。".into()
        } else {
            format!(
                "网络流式请求被本地代理或远端连接中断（已自动尝试 {attempts} 次，仍遇到 EOF / 连接断开）。"
            )
        };
        return format!(
            "{sum}\n常见原因与解决方式：\n\
             1. 本地代理（如 127.0.0.1:10808 的 v2rayN / Xray / Clash）节点抖动或长连接断开，可重新发送或切换更稳定的节点；\n\
             2. 若当前会话历史步数过多（数千步的大上下文上传更容易触发代理超时断开），可右键左侧工作区选择「新增会话」后再提问。\n\n底层信息：`{head}`"
        );
    }
    format!("调用 `agy` 失败：\n```\n{raw}\n```")
}

pub(crate) fn validate_session_id(session_id: &str) -> io::Result<()> {
    if session_id.trim().is_empty()
        || session_id.contains('/')
        || session_id.contains('\\')
        || session_id.contains("..")
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "非法的会话 ID"));
    }
    Ok(())
}

pub fn resolve_model_slug_to_display(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("flash-worker") || lower.contains("worker-agy") {
        return None;
    }
    if let Some(f) = current_discovered_models()
        .into_iter()
        .find(|m| m.id.eq_ignore_ascii_case(trimmed) || m.label.eq_ignore_ascii_case(trimmed))
    {
        return Some(crate::domain::canonicalize_model_display(&f.label));
    }
    #[rustfmt::skip]
    const MAP: &[(&str, &str)] = &[
        ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)"),
        ("gemini-pro-orchestrator", "Orchestrator (Carbon)"),
        ("gemini-pro-orchestrator-carbon", "Orchestrator (Carbon)"),
        ("gemini-pro-orchestrator-opus", "Orchestrator (Opus 5.5)"),
        ("gemini-pro-orchestrator-argon", "Orchestrator (Argon)"),
        ("gemini-4-neon-xhigh", "Gemini Neon (XHigh)"), ("gemini-4-neon-high", "Gemini Neon (High)"),
        ("gemini-4-neon-medium", "Gemini Neon (Medium)"), ("gemini-4-neon-low", "Gemini Neon (Low)"),
        ("gemini-helium-xhigh", "Gemini Helium (XHigh)"), ("gemini-helium-high", "Gemini Helium (High)"),
        ("gemini-helium-medium", "Gemini Helium (Medium)"), ("gemini-helium-low", "Gemini Helium (Low)"),
        ("gemini-4-hydrogen-xhigh", "Gemini Hydrogen (XHigh)"), ("gemini-4-hydrogen-high", "Gemini Hydrogen (High)"),
        ("gemini-4-hydrogen-medium", "Gemini Hydrogen (Medium)"), ("gemini-4-hydrogen-low", "Gemini Hydrogen (Low)"),
        ("gemini-4-carbon-high", "Gemini Carbon (High)"), ("gemini-4-carbon-medium", "Gemini Carbon (Medium)"),
        ("gemini-4-carbon-low", "Gemini Carbon (Low)"), ("gemini-4-argon-high", "Gemini Argon (High)"),
        ("gemini-4-argon-medium", "Gemini Argon (Medium)"), ("gemini-4-argon-low", "Gemini Argon (Low)"),
        ("gemini-3.8-flash-high", "Gemini 3.8 Flash (High)"), ("gemini-3.8-flash-medium", "Gemini 3.8 Flash (Medium)"),
        ("gemini-3.8-flash-low", "Gemini 3.8 Flash (Low)"), ("claude-opus-5-5-high", "Claude Opus 5.5 (High)"),
        ("claude-opus-5-5-medium", "Claude Opus 5.5 (Medium)"), ("claude-opus-5-5-low", "Claude Opus 5.5 (Low)"),
        ("claude-sonnet-5-5-high", "Claude Sonnet 5.5 (High)"), ("claude-sonnet-5-5-medium", "Claude Sonnet 5.5 (Medium)"),
        ("claude-sonnet-5-5-low", "Claude Sonnet 5.5 (Low)"), ("gpt-oss-120b-medium", "GPT-OSS 120B (Medium)"),
    ];
    MAP.iter()
        .find(|&&(k, _)| k == lower)
        .map(|&(_, v)| v.into())
        .or_else(|| {
            let canon = crate::domain::canonicalize_model_display(trimmed);
            (canon != trimmed).then_some(canon)
        })
}

#[derive(Debug, Clone)]
pub struct BtwRequest {
    pub workspace_dir: String,
    pub model_display: String,
    pub orchestrator_settings_json: Option<String>,
    pub prompt: String,
}

#[derive(Debug, Clone)]
pub struct BtwOutcome {
    pub response_text: Option<String>,
    pub error_message: Option<String>,
}

fn btw_err(msg: impl Into<String>) -> BtwOutcome {
    BtwOutcome {
        response_text: None,
        error_message: Some(msg.into()),
    }
}

pub fn run_btw_side_question_cancellable(
    req: BtwRequest,
    cancel_flag: Arc<AtomicBool>,
    child_slot: TurnChildSlot,
) -> BtwOutcome {
    run_btw_side_question_with_options(
        req,
        &resolve_agy_binary(),
        Path::new(BTW_INTERNAL_WORKSPACE),
        BTW_RETRY_BACKOFF_MS,
        true,
        cancel_flag,
        child_slot,
    )
}

pub(crate) fn run_btw_side_question_with_options(
    req: BtwRequest,
    agy_bin: &Path,
    btw_workspace: &Path,
    retry_backoff_ms: &[u64],
    cleanup_storage: bool,
    cancel_flag: Arc<AtomicBool>,
    child_slot: TurnChildSlot,
) -> BtwOutcome {
    let _ = fs::create_dir_all(btw_workspace);
    let max_attempts = retry_backoff_ms.len() + 1;
    for attempt in 1..=max_attempts {
        if cancel_flag.load(Ordering::Acquire) {
            return btw_err("已取消本次 `/btw` 侧问。");
        }
        let mut cmd = Command::new(agy_bin);
        cmd.current_dir(btw_workspace).args([
            "--dangerously-skip-permissions",
            "--mode",
            "plan",
            "--output-format",
            "stream-json",
        ]);
        if !req.workspace_dir.trim().is_empty() && Path::new(&req.workspace_dir).is_dir() {
            cmd.arg("--add-dir").arg(&req.workspace_dir);
        }
        let slug = model_display_to_agy_slug(&req.model_display);
        apply_common_agy_args(
            &mut cmd,
            slug.as_deref(),
            req.orchestrator_settings_json.as_deref(),
        );
        cmd.arg(format!("-p={}", req.prompt))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = match spawn_child_with_parent_death_sig(cmd) {
            Ok(c) => c,
            Err(e) => return btw_err(format!("无法启动 `/btw` 侧问进程：{e}")),
        };
        let (stdout_pipe, stderr_h) = (child.stdout.take(), spawn_pipe_bytes(child.stderr.take()));
        let child_arc: SharedChildHandle = Arc::new(Mutex::new(child));
        if let Ok(mut slot) = child_slot.lock() {
            *slot = Some(Arc::clone(&child_arc));
        }

        let mut acc = StreamJsonAcc::default();
        if let Some(out) = stdout_pipe {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if cancel_flag.load(Ordering::Acquire) {
                    if let Ok(mut c) = child_arc.lock() {
                        let _ = c.kill();
                    }
                    break;
                }
                let _ = acc.feed(&line);
            }
        }
        let status = child_arc.lock().ok().and_then(|mut c| c.wait().ok());
        if let Ok(mut slot) = child_slot.lock() {
            *slot = None;
        }
        let stderr_raw = String::from_utf8_lossy(&stderr_h.join().unwrap_or_default()).into_owned();
        if cleanup_storage && let Some(cid) = acc.conv_id {
            let _ = delete_session_in_storage(&cid);
        }
        if cancel_flag.load(Ordering::Acquire) {
            return btw_err("已取消本次 `/btw` 侧问。");
        }
        let (res_ok, resp_txt, res_err) = match acc.result {
            Some((ok, r, e, _)) => (
                Some(ok),
                r.filter(|s| !s.trim().is_empty()),
                e.filter(|s| !s.trim().is_empty()),
            ),
            None => (None, None, None),
        };
        let err_txt = res_err.or(acc.err_notice);
        if let Some(resp) = resp_txt.or_else(|| {
            (!acc.streamed.trim().is_empty() && res_ok != Some(false) && err_txt.is_none())
                .then_some(acc.streamed)
        }) {
            return BtwOutcome {
                response_text: Some(resp),
                error_message: None,
            };
        }
        let filt: Vec<&str> = stderr_raw
            .lines()
            .map(str::trim)
            .filter(|l| {
                !l.is_empty()
                    && !l
                        .get(..8)
                        .is_some_and(|p| p.eq_ignore_ascii_case("warning:"))
            })
            .collect();
        let raw_err = err_txt
            .or_else(|| (!filt.is_empty()).then(|| filt.join("\n")))
            .unwrap_or_else(|| {
                format!(
                    "`/btw` 未返回回答（退出码 {:?}）",
                    status.and_then(|s| s.code())
                )
            });
        if attempt < max_attempts && is_transient_agy_network_error(&raw_err) {
            if !retry_backoff_sleep(attempt, max_attempts, retry_backoff_ms, 400, &cancel_flag) {
                return btw_err("已取消本次 `/btw` 侧问。");
            }
            continue;
        }
        return btw_err(humanize_agy_error_with_attempts(&raw_err, attempt));
    }
    unreachable!("btw retry loop always returns")
}

#[cfg_attr(test, allow(dead_code))]
pub fn fetch_cny_fx_rates() -> Result<FxRatesSnapshot, String> {
    const ENDPOINTS: &[&str] = &[
        "https://open.er-api.com/v6/latest/CNY",
        "https://cdn.jsdelivr.net/npm/@fawazahmed0/currency-api@latest/v1/currencies/cny.min.json",
    ];
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let mut last_err = String::from("汇率接口无响应");
    for url in ENDPOINTS {
        match Command::new("curl")
            .args(["-fsSL", "--max-time", "6", url])
            .output()
        {
            Ok(out) if out.status.success() => {
                if let Some(snap) = parse_cny_fx_json(&String::from_utf8_lossy(&out.stdout), now) {
                    let _ = FX_CACHE_STORE.save(&snap);
                    return Ok(snap);
                }
                last_err = format!("汇率响应解析失败: {url}");
            }
            Ok(out) => {
                let e = String::from_utf8_lossy(&out.stderr).trim().to_string();
                last_err = if e.is_empty() {
                    format!("请求 {url} 失败 (status={})", out.status)
                } else {
                    e
                };
            }
            Err(e) => last_err = format!("启动 curl 失败: {e}"),
        }
    }
    Err(last_err)
}
