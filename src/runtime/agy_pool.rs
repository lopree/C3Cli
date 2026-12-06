use crate::domain::{
    DiscoveredAgyModel, ExecutionMode, FxRatesSnapshot, clean_cli_terminal_output,
    encode_workspace_uris_json, model_display_to_agy_slug, parse_agy_models_output,
    parse_cny_fx_json,
};
use crate::runtime::antigravity_cli_dir;
use crate::runtime::ask_bridge::active_ask_sock;
use crate::runtime::json_store::{
    current_discovered_models, fx_cache_path, save_fx_rates_cache_to_path,
    store_discovered_models_cache,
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

pub(crate) fn first_slash_command_lower(prompt: &str) -> Option<String> {
    let first_token = prompt.split_whitespace().next()?;
    first_token
        .starts_with('/')
        .then(|| first_token.to_ascii_lowercase())
}

/// Returns `true` when `prompt` invokes `/compact` (with or without optional arguments).
pub(crate) fn is_compact_slash_prompt(prompt: &str) -> bool {
    first_slash_command_lower(prompt).as_deref() == Some("/compact")
}

/// Returns the maximum transient network retry attempts permitted for `prompt`.
///
/// Non-chat system/management slash commands run at most once so transient EOF/TLS drops
/// never replay `/compact`, `/schedule`, or configuration commands repeatedly.
pub(crate) fn max_transient_attempts_for_prompt(prompt: &str) -> usize {
    if let Some(cmd_lower) = first_slash_command_lower(prompt)
        && matches!(
            cmd_lower.as_str(),
            "/compact"
                | "/schedule"
                | "/plugin"
                | "/permissions"
                | "/hooks"
                | "/agents"
                | "/skills"
                | "/credits"
                | "/changelog"
        )
    {
        return 1;
    }
    MAX_AGY_TRANSIENT_ATTEMPTS
}

pub type SharedChildHandle = Arc<Mutex<Child>>;
pub type TurnChildSlot = Arc<Mutex<Option<SharedChildHandle>>>;

pub fn resolve_agy_binary() -> PathBuf {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("agy");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let local_bin = home.join(".local").join("bin").join("agy");
        if local_bin.is_file() {
            return local_bin;
        }
    }
    PathBuf::from("agy")
}

/// Builds interactive `agy` CLI arguments to resume an existing conversation or start fresh in workspace.
pub fn build_session_cli_args(
    session_id: Option<&str>,
    has_real_conversation: bool,
) -> Vec<String> {
    if has_real_conversation && let Some(cid) = session_id.map(str::trim).filter(|s| !s.is_empty())
    {
        return vec!["--conversation".to_string(), cid.to_string()];
    }
    Vec::new()
}

/// Parses KDE's `~/.config/kdeglobals` `[General]` `TerminalApplication=` setting.
pub fn parse_kde_default_terminal(kdeglobals_content: &str) -> Option<String> {
    let mut in_general = false;
    for raw_line in kdeglobals_content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_general = line.eq_ignore_ascii_case("[General]");
            continue;
        }
        if in_general
            && let Some((key, val)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("TerminalApplication")
            && let Some(token) = val.split_whitespace().next()
        {
            return Some(token.to_string());
        }
    }
    None
}

/// Builds the exact executable + argument vector to launch `agy` inside a given terminal emulator.
pub fn default_terminal_command_spec(
    terminal_bin: &str,
    workspace: &str,
    agy_bin: &Path,
    agy_args: &[String],
) -> (String, Vec<String>) {
    let agy_str = agy_bin.to_string_lossy().into_owned();
    let base = Path::new(terminal_bin)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(terminal_bin)
        .to_ascii_lowercase();

    let mut args: Vec<String> = Vec::new();
    match base.as_str() {
        "konsole" => {
            if !workspace.is_empty() {
                args.push("--workdir".into());
                args.push(workspace.into());
            }
            args.push("-e".into());
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
        "alacritty" => {
            if !workspace.is_empty() {
                args.push("--working-directory".into());
                args.push(workspace.into());
            }
            args.push("-e".into());
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
        "kitty" => {
            if !workspace.is_empty() {
                args.push("--directory".into());
                args.push(workspace.into());
            }
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
        "wezterm" => {
            args.push("start".into());
            if !workspace.is_empty() {
                args.push("--cwd".into());
                args.push(workspace.into());
            }
            args.push("--".into());
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
        "gnome-terminal" => {
            if !workspace.is_empty() {
                args.push(format!("--working-directory={workspace}"));
            }
            args.push("--".into());
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
        "xfce4-terminal" => {
            if !workspace.is_empty() {
                args.push(format!("--working-directory={workspace}"));
            }
            args.push("-x".into());
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
        "xdg-terminal-exec" => {
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
        _ => {
            args.push("-e".into());
            args.push(agy_str);
            args.extend(agy_args.iter().cloned());
        }
    }
    (terminal_bin.to_string(), args)
}

/// Launches an interactive `agy` CLI session inside the system default terminal emulator (detached).
pub fn launch_session_cli_in_default_terminal(
    workspace: &str,
    agy_bin: PathBuf,
    agy_args: Vec<String>,
) {
    let target_ws = workspace.to_string();
    std::thread::spawn(move || {
        let mut candidates: Vec<String> = Vec::new();
        let mut push_unique = |cand: String| {
            let trimmed = cand.trim().to_string();
            if !trimmed.is_empty() && !candidates.iter().any(|c| c == &trimmed) {
                candidates.push(trimmed);
            }
        };

        if let Ok(term_env) = std::env::var("TERMINAL")
            && let Some(tok) = term_env.split_whitespace().next()
        {
            push_unique(tok.to_string());
        }
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
            && let Ok(kde_raw) = fs::read_to_string(home.join(".config").join("kdeglobals"))
            && let Some(kde_term) = parse_kde_default_terminal(&kde_raw)
        {
            push_unique(kde_term);
        }
        for fallback in [
            "xdg-terminal-exec",
            "x-terminal-emulator",
            "konsole",
            "alacritty",
            "kitty",
            "wezterm",
            "gnome-terminal",
            "xfce4-terminal",
            "xterm",
        ] {
            push_unique(fallback.to_string());
        }

        for term_bin in candidates {
            let (bin, args) =
                default_terminal_command_spec(&term_bin, &target_ws, &agy_bin, &agy_args);
            let mut cmd = Command::new(&bin);
            cmd.args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if Path::new(&target_ws).is_dir() {
                cmd.current_dir(&target_ws);
            }
            if let Ok(mut child) = cmd.spawn() {
                let _ = child.wait();
                return;
            }
        }
    });
}

/// Extracts the latest authenticated `agy` account email from a CLI log snippet.
pub fn parse_logged_in_account_from_log(content: &str) -> Option<String> {
    let is_valid_email = |s: &str| -> bool {
        let s = s.trim();
        if s.len() < 5 || s.len() > 128 || s.chars().any(char::is_whitespace) {
            return false;
        }
        let Some((local, domain)) = s.split_once('@') else {
            return false;
        };
        !local.is_empty()
            && !domain.is_empty()
            && !domain.contains('@')
            && domain.contains('.')
            && !domain.starts_with('.')
            && !domain.ends_with('.')
    };

    for line in content.lines().rev() {
        if let Some(pos) = line.find("applyAuthResult:") {
            let rest = &line[pos + "applyAuthResult:".len()..];
            if let Some(epos) = rest.find("email=") {
                let tail = &rest[epos + "email=".len()..];
                let cand = tail
                    .split(|c: char| c == ',' || c.is_whitespace() || c == ')' || c == ']')
                    .next()
                    .unwrap_or("")
                    .trim();
                if is_valid_email(cand) {
                    return Some(cand.to_string());
                }
            }
        }
        if let Some(pos) = line.find("authenticated successfully as ") {
            let tail = &line[pos + "authenticated successfully as ".len()..];
            let cand = tail
                .split(|c: char| c == ',' || c.is_whitespace() || c == ')' || c == ']')
                .next()
                .unwrap_or("")
                .trim();
            if is_valid_email(cand) {
                return Some(cand.to_string());
            }
        }
    }
    None
}

pub(crate) fn read_log_tail_for_auth(path: &Path) -> Option<String> {
    use std::io::{Seek, SeekFrom};

    let meta = fs::metadata(path).ok()?;
    let len = meta.len();
    const MAX_BYTES: u64 = 256 * 1024;
    if len <= MAX_BYTES {
        return fs::read_to_string(path).ok();
    }
    let mut file = File::open(path).ok()?;
    let _ = file.seek(SeekFrom::Start(len - MAX_BYTES));
    let mut buf = Vec::with_capacity(MAX_BYTES as usize);
    file.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Detects the currently authenticated `agy` account email from `cli.log` / recent `log/cli-*.log`.
pub fn detect_logged_in_account_in_dir(cli_dir: &Path) -> Option<String> {
    let latest_link = cli_dir.join("cli.log");
    if let Some(text) = read_log_tail_for_auth(&latest_link)
        && let Some(email) = parse_logged_in_account_from_log(&text)
    {
        return Some(email);
    }

    let log_dir = cli_dir.join("log");
    let entries = fs::read_dir(&log_dir).ok()?;
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_str()?;
            if !name.starts_with("cli-") || !name.ends_with(".log") {
                return None;
            }
            let mtime = e
                .metadata()
                .ok()?
                .modified()
                .unwrap_or(SystemTime::UNIX_EPOCH);
            Some((mtime, p))
        })
        .collect();
    files.sort_by_key(|a| std::cmp::Reverse(a.0));

    for (_, path) in files.into_iter().take(12) {
        if let Some(text) = read_log_tail_for_auth(&path)
            && let Some(email) = parse_logged_in_account_from_log(&text)
        {
            return Some(email);
        }
    }
    None
}

pub fn detect_logged_in_account() -> Option<String> {
    antigravity_cli_dir().and_then(|dir| detect_logged_in_account_in_dir(&dir))
}

/// Executes `cmd` with null stdin and piped stdout/stderr, killing and reaping the child
/// (and its Unix process group) if it fails to finish within `timeout`.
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
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(mut p) = stdout_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_handle = thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(mut p) = stderr_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    #[cfg(unix)]
                    {
                        unsafe extern "C" {
                            fn kill(pid: i32, sig: i32) -> i32;
                        }
                        let pid = child.id() as i32;
                        if pid > 0 {
                            // SAFETY: `child` was placed in its own process group (`pgid == pid`)
                            // via `CommandExt::process_group(0)`, so `-pid` targets only its group.
                            unsafe {
                                let _ = kill(-pid, 9);
                            }
                        }
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("外部命令执行超时（>{timeout:?}）"),
                    ));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(err);
            }
        }
    };

    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// Probes `agy --version` using `agy_bin` and extracts the trimmed semantic version token.
pub fn detect_agy_version_with_bin(agy_bin: &Path) -> Option<String> {
    let mut cmd = Command::new(agy_bin);
    cmd.arg("--version");
    let output = run_command_output_with_timeout(&mut cmd, Duration::from_secs(5)).ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = clean_cli_terminal_output(&String::from_utf8_lossy(&output.stdout));
    let stderr = clean_cli_terminal_output(&String::from_utf8_lossy(&output.stderr));
    let combined = if stdout.is_empty() { stderr } else { stdout };
    let first_line = combined.lines().next()?.trim();
    let mut rest = first_line;
    if let Some(after_agy) = rest
        .strip_prefix("agy")
        .or_else(|| rest.strip_prefix("AGY"))
        && after_agy.starts_with(char::is_whitespace)
    {
        rest = after_agy.trim_start();
    }
    let ver = rest
        .trim_start_matches(['v', 'V'])
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim();
    (!ver.is_empty()).then(|| ver.to_string())
}

/// Detects the installed `agy` CLI version via `agy --version`.
#[cfg(not(test))]
pub fn detect_agy_version() -> Option<String> {
    let agy_bin = resolve_agy_binary();
    detect_agy_version_with_bin(&agy_bin)
}

/// Queries `<agy_bin> --output-format json models` (note: global flag must precede `models`).
pub fn fetch_agy_models_with_bin(agy_bin: &Path) -> Result<Vec<DiscoveredAgyModel>, String> {
    let mut cmd = Command::new(agy_bin);
    cmd.args(["--output-format", "json", "models"]);
    let output = run_command_output_with_timeout(&mut cmd, Duration::from_secs(15))
        .map_err(|err| format!("无法执行 agy models：{err}"))?;

    let stdout_raw = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr_raw = String::from_utf8_lossy(&output.stderr).into_owned();
    let parsed = parse_agy_models_output(&stdout_raw);
    if !parsed.is_empty() {
        return Ok(parsed);
    }
    let parsed_err = parse_agy_models_output(&stderr_raw);
    if !parsed_err.is_empty() {
        return Ok(parsed_err);
    }
    let reason = clean_cli_terminal_output(&stderr_raw);
    let fallback = clean_cli_terminal_output(&stdout_raw);
    Err(if !reason.is_empty() {
        reason
    } else if !fallback.is_empty() {
        fallback
    } else {
        format!(
            "agy --output-format json models 未返回模型列表（退出码 {:?}）",
            output.status.code()
        )
    })
}

/// Fetches the live model list from `agy --output-format json models` and persists it to cache.
#[cfg(not(test))]
pub fn fetch_and_cache_agy_models() -> Result<Vec<DiscoveredAgyModel>, String> {
    let agy_bin = resolve_agy_binary();
    let models = fetch_agy_models_with_bin(&agy_bin)?;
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
    let mut update_cmd = Command::new(agy_bin);
    update_cmd.arg("update");
    let output = match run_command_output_with_timeout(&mut update_cmd, Duration::from_secs(120)) {
        Ok(out) => out,
        Err(err) => {
            let outcome = AgyUpdateOutcome {
                ok: false,
                old_version: old_version.clone(),
                new_version: old_version,
                models_synced: 0,
                toast_text: " ⚠ agy 更新失败：无法启动 agy 进程 ".into(),
                detail_message: format!("无法启动 `{}` 执行 `update`：{err}", agy_bin.display()),
            };
            return (outcome, Vec::new());
        }
    };

    let stdout_clean = clean_cli_terminal_output(&String::from_utf8_lossy(&output.stdout));
    let stderr_clean = clean_cli_terminal_output(&String::from_utf8_lossy(&output.stderr));
    let cli_notes = [stdout_clean.as_str(), stderr_clean.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");

    let new_version = detect_agy_version_with_bin(agy_bin).or_else(|| old_version.clone());

    if !output.status.success() {
        let ver_line = new_version
            .as_deref()
            .map(|v| format!("当前 `agy` 版本：`v{v}`\n"))
            .unwrap_or_default();
        let reason = if cli_notes.is_empty() {
            format!("进程退出码 `{:?}`", output.status.code())
        } else {
            cli_notes
        };
        let outcome = AgyUpdateOutcome {
            ok: false,
            old_version,
            new_version,
            models_synced: 0,
            toast_text: " ⚠ agy 更新失败，请查看对话区详情 ".into(),
            detail_message: format!("**`agy update` 执行失败**\n{ver_line}详情：\n{reason}"),
        };
        return (outcome, Vec::new());
    }

    let (models, models_err) = match fetch_agy_models_with_bin(agy_bin) {
        Ok(list) => (list, None),
        Err(err) => (Vec::new(), Some(err)),
    };
    let models_synced = models.len();

    let version_changed = matches!(
        (&old_version, &new_version),
        (Some(old_v), Some(new_v)) if old_v != new_v
    ) || (old_version.is_none() && new_version.is_some());

    let ver_summary = match (&old_version, &new_version) {
        (Some(old_v), Some(new_v)) if old_v != new_v => {
            format!("已从 `v{old_v}` 升级至 **`v{new_v}`**")
        }
        (_, Some(new_v)) => format!("已是最新版本 **`v{new_v}`**"),
        _ => "检查完成".to_string(),
    };

    let toast_text = match (version_changed, &new_version) {
        (true, Some(v)) => format!(" ✓ agy 已更新至 v{v}（同步 {models_synced} 款模型） "),
        (false, Some(v)) => format!(" ✓ agy 已是最新版本 v{v}（同步 {models_synced} 款模型） "),
        _ => format!(" ✓ agy 更新完成（同步 {models_synced} 款模型） "),
    };

    let mut detail_lines = vec![format!("**`agy CLI` 更新结果**：{ver_summary}")];
    if models_synced > 0 {
        detail_lines.push(format!("- 模型目录已动态同步：共 **{models_synced}** 个可用模型挡位（可在设置/顶部模型列表直接切换）"));
    } else if let Some(err) = models_err {
        detail_lines.push(format!("- 模型列表未能自动刷新（已保留缓存目录）：{err}"));
    }
    if !cli_notes.is_empty() {
        detail_lines.push(format!("- `agy update` 输出：\n```\n{cli_notes}\n```"));
    }

    let outcome = AgyUpdateOutcome {
        ok: true,
        old_version,
        new_version,
        models_synced,
        toast_text,
        detail_message: detail_lines.join("\n"),
    };
    (outcome, models)
}

/// Executes `<agy_bin> update`, re-detects the binary version, and fetches the updated model catalog.
#[cfg(test)]
pub fn run_agy_update_with_bin(agy_bin: &Path) -> AgyUpdateOutcome {
    run_agy_update_internal(agy_bin).0
}

/// Runs `agy update`, refreshes version & model catalog cache, and returns the structured outcome.
pub fn run_agy_update() -> AgyUpdateOutcome {
    let agy_bin = resolve_agy_binary();
    let (outcome, models) = run_agy_update_internal(&agy_bin);
    if !models.is_empty() {
        store_discovered_models_cache(&models);
    }
    outcome
}

/// Identifies transient proxy/TLS/SSE stream EOF or connection drops eligible for automatic retry.
pub(crate) fn is_transient_agy_network_error(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    let non_retryable = [
        "quota",
        "rate limit",
        "429",
        "unauthenticated",
        "not logged into",
        "permission denied",
        "invalid_argument",
        "invalid argument",
    ];
    if non_retryable.iter().any(|marker| lower.contains(marker)) {
        return false;
    }

    let transient_markers = [
        ": eof",
        "unexpected eof",
        "connection reset by peer",
        "connection reset",
        "connection refused",
        "tls handshake timeout",
        "timeout awaiting response headers",
        "stream idle timeout",
        "i/o timeout",
        "temporary failure",
        "network is unreachable",
        "http2: client connection lost",
        "server closed idle connection",
        "broken pipe",
        "interrupted before the response finished",
        "service is currently unavailable",
        "code 503",
        "502 bad gateway",
        "504 gateway timeout",
    ];
    if transient_markers
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return true;
    }
    if lower.trim().ends_with("eof") {
        return true;
    }
    lower.contains("context deadline exceeded")
        && (lower.contains("https://")
            || lower.contains("request failed")
            || lower.contains("stream idle timeout"))
}

pub(crate) fn sleep_cancellable(total: Duration, cancel_flag: &AtomicBool) -> bool {
    let mut elapsed = Duration::ZERO;
    let slice = Duration::from_millis(50);
    while elapsed < total {
        if cancel_flag.load(Ordering::Acquire) {
            return false;
        }
        let step = (total - elapsed).min(slice);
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
    let payload = serde_json::json!({
        "event": "user",
        "message": {
            "role": "user",
            "content": prompt,
        }
    });
    format!("{payload}\n")
}

pub(crate) fn extract_cid_from_json(obj: &serde_json::Value) -> Option<String> {
    obj.get("conversation_id")
        .or_else(|| obj.get("session_id"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

pub(crate) fn extract_stream_error_text(v: &serde_json::Value) -> Option<String> {
    v.as_str()
        .or_else(|| v.get("message").and_then(|m| m.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

pub(crate) fn format_agy_command_fallback(cmd_val: &serde_json::Value) -> Option<String> {
    let name = cmd_val
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let data = cmd_val.get("data");
    match name {
        "compact" => return Some(COMPACT_CHECKPOINT_DONE_REPLY.to_string()),
        "agents" => {
            let count = data
                .and_then(|d| d.get("agents"))
                .and_then(|a| a.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            if count == 0 {
                return Some("当前未配置自定义子智能体（/agents 为空）。".to_string());
            }
        }
        "hooks" => {
            if let Some(d) = data
                && let Ok(pretty) = serde_json::to_string_pretty(d)
                && pretty == "{}"
            {
                return Some("当前未配置自定义生命周期 Hooks。".to_string());
            }
        }
        _ => {}
    }
    if let Some(d) = data
        && !d.is_null()
        && let Ok(pretty) = serde_json::to_string_pretty(d)
        && !pretty.is_empty()
    {
        return Some(format!("命令 `/{name}` 执行结果：\n```json\n{pretty}\n```"));
    }
    (!name.is_empty()).then(|| format!("命令 `/{name}` 已执行完成。"))
}

pub(crate) fn parse_stream_json_line(line: &str) -> Option<StreamJsonEvent> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val = serde_json::from_str::<serde_json::Value>(trimmed).ok()?;
    let event = val.get("event").and_then(|v| v.as_str())?;
    let top_cid = extract_cid_from_json(&val);

    match event {
        "init" => Some(StreamJsonEvent::Init {
            conversation_id: top_cid,
        }),
        "step_update" => {
            let su = val.get("step_update").unwrap_or(&val);
            let conversation_id = extract_cid_from_json(su).or(top_cid);
            let text_delta = su
                .get("text_delta")
                .or_else(|| su.get("textDelta"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            Some(StreamJsonEvent::StepDelta {
                conversation_id,
                text_delta,
            })
        }
        "error" => {
            let msg = val
                .get("error")
                .and_then(extract_stream_error_text)
                .or_else(|| val.get("message").and_then(extract_stream_error_text))
                .unwrap_or_default();
            (!msg.is_empty()).then_some(StreamJsonEvent::ErrorNotice { message: msg })
        }
        "result" => {
            let res = val.get("result").unwrap_or(&val);
            let conversation_id = extract_cid_from_json(res).or(top_cid).or_else(|| {
                res.get("transcript_path")
                    .and_then(|v| v.as_str())
                    .and_then(extract_uuid_from_transcript_path)
            });
            let response = res
                .get("response")
                .or_else(|| res.get("text"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| res.get("command").and_then(format_agy_command_fallback));
            let error = res
                .get("error")
                .and_then(extract_stream_error_text)
                .or_else(|| val.get("error").and_then(extract_stream_error_text));
            let finished_reason = res
                .get("finished_reason")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let status_str = res.get("status").and_then(|v| v.as_str()).unwrap_or("");
            let status_ok = (status_str.eq_ignore_ascii_case("OK")
                || status_str.eq_ignore_ascii_case("SUCCESS")
                || (status_str.is_empty() && error.is_none()))
                && error.is_none()
                && finished_reason.as_deref() != Some("error");
            Some(StreamJsonEvent::Result {
                conversation_id,
                status_ok,
                response,
                error,
                finished_reason,
            })
        }
        _ => None,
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

    const PR_SET_PDEATHSIG: i32 = 1;
    const SIGTERM: i32 = 15;
    let expected_ppid = std::process::id() as i32;

    // SAFETY: Post-fork `pre_exec` invokes only async-signal-safe libc syscalls (`prctl`,
    // `getppid`, `raise`) with zero heap allocations or mutex operations.
    unsafe {
        cmd.pre_exec(move || {
            if prctl(PR_SET_PDEATHSIG, SIGTERM as usize, 0, 0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            if getppid() != expected_ppid {
                let _ = raise(SIGTERM);
            }
            Ok(())
        });
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn attach_linux_parent_death_signal(_cmd: &mut Command) {}

type SpawnJob = (Command, mpsc::SyncSender<io::Result<Child>>);
static PDEATHSIG_SPAWNER: OnceLock<Mutex<mpsc::Sender<SpawnJob>>> = OnceLock::new();

/// Spawns `cmd` from a single process-lifetime daemon thread with Linux `PR_SET_PDEATHSIG`.
///
/// Using an immortal spawner thread is critical on Linux because `PR_SET_PDEATHSIG` triggers when
/// the *spawning OS thread* exits (`man 2 prctl`): spawning warm `agy` workers directly from
/// short-lived per-turn worker threads would otherwise terminate them as soon as turn 1 finishes.
pub(crate) fn spawn_child_with_parent_death_sig(cmd: Command) -> io::Result<Child> {
    let spawner_mutex = PDEATHSIG_SPAWNER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<SpawnJob>();
        let _ = thread::Builder::new()
            .name("anticli-proc-spawner".into())
            .spawn(move || {
                while let Ok((mut job_cmd, reply_tx)) = rx.recv() {
                    attach_linux_parent_death_signal(&mut job_cmd);
                    let res = spawn_with_etxtbsy_retry(&mut job_cmd);
                    let _ = reply_tx.send(res);
                }
            });
        Mutex::new(tx)
    });

    let (reply_tx, reply_rx) = mpsc::sync_channel::<io::Result<Child>>(1);
    let send_ok = {
        let tx = spawner_mutex.lock().unwrap_or_else(|e| e.into_inner());
        tx.send((cmd, reply_tx))
    };
    match send_ok {
        Ok(()) => reply_rx
            .recv()
            .unwrap_or_else(|_| Err(io::Error::other("spawner thread disconnected"))),
        Err(mpsc::SendError((mut fallback_cmd, _))) => {
            attach_linux_parent_death_signal(&mut fallback_cmd);
            spawn_with_etxtbsy_retry(&mut fallback_cmd)
        }
    }
}

/// Spawns `cmd`, retrying briefly on Linux `ETXTBSY` (`os error 26`) caused by concurrent
/// `fork()` inheriting a freshly written executable's file descriptor in parallel threads.
pub(crate) fn spawn_with_etxtbsy_retry(cmd: &mut Command) -> io::Result<Child> {
    let mut attempts = 0;
    loop {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(err)
                if attempts < 6
                    && (err.kind() == io::ErrorKind::ExecutableFileBusy
                        || err.raw_os_error() == Some(26)) =>
            {
                attempts += 1;
                thread::sleep(Duration::from_millis(8 * attempts));
            }
            Err(err) => return Err(err),
        }
    }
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
            cmd.current_dir(workspace_dir);
            cmd.arg("--add-dir").arg(workspace_dir);
            allowed_dirs.insert(PathBuf::from(workspace_dir));
        }
        for extra_dir in extra_dirs {
            cmd.arg("--add-dir").arg(extra_dir);
            allowed_dirs.insert(extra_dir.clone());
        }
        if let Some(cid) = conversation_id {
            cmd.arg("--conversation").arg(cid);
        }
        if let Some(slug) = model_slug {
            cmd.arg("--model").arg(slug);
        }
        if let Some(settings_json) = settings_override_json {
            cmd.arg("--settings").arg(settings_json);
        }
        if let Some(ask_sock) = active_ask_sock() {
            cmd.env("RATATUI_ANTICLI_ASK_SOCK", ask_sock);
            if let Some(sid) = ui_session_id.filter(|s| !s.trim().is_empty()) {
                cmd.env("RATATUI_ANTICLI_SESSION_ID", sid);
            }
        }
        // Always pass --dangerously-skip-permissions (preventing headless `soft-denying tool confirmation`
        // aborts on attempt-1 EOF in Plan mode, while `--mode plan` preserves read-only behavior).
        cmd.arg("--dangerously-skip-permissions")
            .arg("--mode")
            .arg(exec_mode.as_agy_flag())
            .arg("--input-format")
            .arg("stream-json")
            .arg("--output-format")
            .arg("stream-json")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = spawn_child_with_parent_death_sig(cmd)
            .map_err(|err| format!("无法启动 `agy` 常驻命令行进程：{err}"))?;

        let stdin = child.stdin.take();
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let (stdout_tx, stdout_rx) = mpsc::channel();
        thread::spawn(move || {
            if let Some(pipe) = stdout_pipe {
                let reader = BufReader::new(pipe);
                for line in reader.lines().map_while(Result::ok) {
                    if stdout_tx.send(WorkerStdoutMsg::Line(line)).is_err() {
                        return;
                    }
                }
            }
            let _ = stdout_tx.send(WorkerStdoutMsg::Eof);
        });

        let stderr_lines = Arc::new(Mutex::new(VecDeque::new()));
        let stderr_buf = Arc::clone(&stderr_lines);
        thread::spawn(move || {
            if let Some(pipe) = stderr_pipe {
                let reader = BufReader::new(pipe);
                for line in reader.lines().map_while(Result::ok) {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let mut guard = stderr_buf.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.len() >= 64 {
                        guard.pop_front();
                    }
                    guard.push_back(trimmed.to_string());
                }
            }
        });

        Ok(Self {
            child: Arc::new(Mutex::new(child)),
            stdin,
            stdout_rx,
            stderr_lines,
            conversation_id: conversation_id.map(ToOwned::to_owned),
            workspace_dir: workspace_dir.to_string(),
            allowed_dirs,
            model_slug: model_slug.map(ToOwned::to_owned),
            settings_override_json: settings_override_json.map(ToOwned::to_owned),
            exec_mode,
            last_used: Instant::now(),
        })
    }

    fn is_alive(&self) -> bool {
        let mut guard = self.child.lock().unwrap_or_else(|e| e.into_inner());
        matches!(guard.try_wait(), Ok(None))
    }

    fn is_compatible(
        &self,
        workspace_dir: &str,
        extra_dirs: &[PathBuf],
        model_slug: Option<&str>,
        exec_mode: ExecutionMode,
        settings_override_json: Option<&str>,
    ) -> bool {
        self.workspace_dir == workspace_dir
            && self.model_slug.as_deref() == model_slug
            && self.settings_override_json.as_deref() == settings_override_json
            && self.exec_mode == exec_mode
            && extra_dirs.iter().all(|d| self.allowed_dirs.contains(d))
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
        let mut guard = self.stderr_lines.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
    }

    fn stderr_snapshot(&self) -> String {
        let guard = self.stderr_lines.lock().unwrap_or_else(|e| e.into_inner());
        guard.iter().cloned().collect::<Vec<_>>().join("\n")
    }

    pub(crate) fn shutdown(&mut self) -> Option<i32> {
        drop(self.stdin.take());
        let mut guard = self.child.lock().unwrap_or_else(|e| e.into_inner());
        for _ in 0..3 {
            match guard.try_wait() {
                Ok(Some(status)) => return status.code(),
                Ok(None) => thread::sleep(Duration::from_millis(15)),
                Err(_) => return None,
            }
        }
        let _ = guard.kill();
        guard.wait().ok().and_then(|st| st.code())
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

pub(crate) fn has_alive_persistent_agy_worker(session_id: &str) -> bool {
    let mut dead_worker = None;
    let alive = {
        let mut pool = persistent_agy_pool()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match pool.get(session_id) {
            Some(worker) if worker.is_alive() => true,
            Some(_) => {
                dead_worker = pool.remove(session_id);
                false
            }
            None => false,
        }
    };
    if let Some(mut w) = dead_worker {
        let _ = w.shutdown();
    }
    alive
}

pub(crate) fn take_compatible_persistent_worker(
    session_id: &str,
    workspace_dir: &str,
    extra_dirs: &[PathBuf],
    model_slug: Option<&str>,
    exec_mode: ExecutionMode,
    settings_override_json: Option<&str>,
) -> Option<PersistentAgyWorker> {
    let mut to_shutdown: Vec<PersistentAgyWorker> = Vec::new();
    let chosen = {
        let mut pool = persistent_agy_pool()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let stale_keys: Vec<String> = pool
            .iter()
            .filter_map(|(k, w)| {
                let expired = now.duration_since(w.last_used) >= PERSISTENT_WORKER_IDLE_TTL;
                (expired || !w.is_alive()).then(|| k.clone())
            })
            .collect();
        for key in stale_keys {
            if let Some(w) = pool.remove(&key) {
                to_shutdown.push(w);
            }
        }

        if let Some(worker) = pool.remove(session_id) {
            if worker.is_compatible(
                workspace_dir,
                extra_dirs,
                model_slug,
                exec_mode,
                settings_override_json,
            ) && worker.drain_stale_stdout_ok()
            {
                Some(worker)
            } else {
                to_shutdown.push(worker);
                None
            }
        } else {
            None
        }
    };

    for mut w in to_shutdown {
        let _ = w.shutdown();
    }
    chosen
}

pub(crate) fn return_persistent_worker(conv_id: String, mut worker: PersistentAgyWorker) {
    if conv_id.trim().is_empty() || !worker.is_alive() {
        let _ = worker.shutdown();
        return;
    }
    worker.conversation_id = Some(conv_id.clone());
    worker.last_used = Instant::now();

    let mut to_shutdown: Vec<PersistentAgyWorker> = Vec::new();
    {
        let mut pool = persistent_agy_pool()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = pool.remove(&conv_id) {
            to_shutdown.push(prev);
        }
        while pool.len() >= MAX_PERSISTENT_AGY_WORKERS {
            let Some(oldest_key) = pool
                .iter()
                .min_by_key(|(_, w)| w.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(evicted) = pool.remove(&oldest_key) {
                to_shutdown.push(evicted);
            }
        }
        pool.insert(conv_id, worker);
    }

    for mut w in to_shutdown {
        let _ = w.shutdown();
    }
}

pub(crate) fn alive_worker_ids_in_pool(
    pool_mutex: &Mutex<HashMap<String, PersistentAgyWorker>>,
) -> HashSet<String> {
    let mut to_shutdown: Vec<PersistentAgyWorker> = Vec::new();
    let alive_ids = {
        let mut pool = pool_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let dead_keys: Vec<String> = pool
            .iter()
            .filter(|(_, w)| !w.is_alive())
            .map(|(k, _)| k.clone())
            .collect();
        for k in dead_keys {
            if let Some(w) = pool.remove(&k) {
                to_shutdown.push(w);
            }
        }
        pool.keys().cloned().collect()
    };
    for mut w in to_shutdown {
        let _ = w.shutdown();
    }
    alive_ids
}

/// Returns the set of session IDs currently holding an alive idle worker in `PERSISTENT_AGY_POOL`,
/// reaping any exited zombie entries outside the pool lock.
pub fn alive_persistent_agy_worker_ids() -> HashSet<String> {
    alive_worker_ids_in_pool(persistent_agy_pool())
}

pub(crate) fn reap_expired_workers_in_pool(
    pool_mutex: &Mutex<HashMap<String, PersistentAgyWorker>>,
    ttl: Duration,
) -> Vec<String> {
    let mut to_shutdown: Vec<PersistentAgyWorker> = Vec::new();
    let mut reaped_ids: Vec<String> = Vec::new();
    {
        let mut pool = pool_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let stale_keys: Vec<String> = pool
            .iter()
            .filter(|(_, w)| now.duration_since(w.last_used) >= ttl || !w.is_alive())
            .map(|(k, _)| k.clone())
            .collect();
        for k in stale_keys {
            if let Some(w) = pool.remove(&k) {
                reaped_ids.push(k);
                to_shutdown.push(w);
            }
        }
    }
    for mut w in to_shutdown {
        let _ = w.shutdown();
    }
    reaped_ids
}

/// Actively reaps idle persistent `agy` workers whose `last_used` exceeded `PERSISTENT_WORKER_IDLE_TTL` (600s)
/// or whose child process already exited, shutting them down outside the pool mutex.
pub fn reap_expired_persistent_agy_workers() -> Vec<String> {
    reap_expired_workers_in_pool(persistent_agy_pool(), PERSISTENT_WORKER_IDLE_TTL)
}

/// Evicts and terminates any idle persistent `agy` daemon cached for `session_id`.
pub fn evict_persistent_agy_worker(session_id: &str) {
    let removed = {
        let mut pool = persistent_agy_pool()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pool.remove(session_id)
    };
    if let Some(mut w) = removed {
        let _ = w.shutdown();
    }
}

pub(crate) const BTW_INTERNAL_WORKSPACE: &str = "/tmp/ratatui-anticli-btw";
pub(crate) const COMPANION_AGENT_NAME: &str = "progress-companion";

/// Shuts down all warm persistent `agy` daemons (invoked cleanly before process exit).
pub fn shutdown_all_persistent_agy_workers() {
    let drained: Vec<PersistentAgyWorker> = {
        let mut pool = persistent_agy_pool()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pool.drain().map(|(_, w)| w).collect()
    };
    for mut w in drained {
        let _ = w.shutdown();
    }
}

enum SingleAgyAttempt {
    Cancelled,
    ProcessError(String),
    Completed {
        status_ok: bool,
        parsed_conv_id: Option<String>,
        parsed_response: Option<String>,
        raw_err: String,
    },
}

enum WorkerTurnExec {
    Cancelled,
    StaleWarmPipe,
    WriteError(String),
    Finished {
        status_ok: bool,
        parsed_conv_id: Option<String>,
        parsed_response: Option<String>,
        raw_err: String,
    },
}

fn execute_turn_on_worker(
    worker: &mut PersistentAgyWorker,
    was_reused_warm: bool,
    prompt: &str,
    cancel_flag: &AtomicBool,
    child_slot: &TurnChildSlot,
) -> WorkerTurnExec {
    if cancel_flag.load(Ordering::Acquire) {
        return WorkerTurnExec::Cancelled;
    }

    worker.clear_stderr();
    {
        let mut guard = child_slot.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(Arc::clone(&worker.child));
    }

    let payload = encode_stream_json_user_prompt(prompt);
    let write_res = match worker.stdin.as_mut() {
        Some(stdin) => stdin
            .write_all(payload.as_bytes())
            .and_then(|()| stdin.flush()),
        None => Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "persistent agy stdin closed",
        )),
    };
    if let Err(err) = write_res {
        *child_slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if cancel_flag.load(Ordering::Acquire) {
            return WorkerTurnExec::Cancelled;
        }
        if was_reused_warm {
            return WorkerTurnExec::StaleWarmPipe;
        }
        return WorkerTurnExec::WriteError(format!("向 `agy` 常驻管道写入请求失败：{err}"));
    }

    struct StreamJsonResultPayload {
        status_ok: bool,
        response: Option<String>,
        error: Option<String>,
        finished_reason: Option<String>,
    }

    let mut parsed_conv_id = worker.conversation_id.clone();
    let mut streamed_text = String::new();
    let mut last_error_notice: Option<String> = None;
    let mut result_event: Option<StreamJsonResultPayload> = None;

    loop {
        if cancel_flag.load(Ordering::Acquire) {
            *child_slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return WorkerTurnExec::Cancelled;
        }

        match worker.stdout_rx.recv_timeout(Duration::from_millis(40)) {
            Ok(WorkerStdoutMsg::Line(line)) => {
                if let Some(ev) = parse_stream_json_line(&line) {
                    match ev {
                        StreamJsonEvent::Init { conversation_id } => {
                            if let Some(cid) = conversation_id {
                                parsed_conv_id = Some(cid);
                            }
                        }
                        StreamJsonEvent::StepDelta {
                            conversation_id,
                            text_delta,
                        } => {
                            if let Some(cid) = conversation_id {
                                parsed_conv_id = Some(cid);
                            }
                            if let Some(delta) = text_delta {
                                streamed_text.push_str(&delta);
                            }
                        }
                        StreamJsonEvent::ErrorNotice { message } => {
                            last_error_notice = Some(message);
                        }
                        StreamJsonEvent::Result {
                            conversation_id,
                            status_ok,
                            response,
                            error,
                            finished_reason,
                        } => {
                            if let Some(cid) = conversation_id {
                                parsed_conv_id = Some(cid);
                            }
                            result_event = Some(StreamJsonResultPayload {
                                status_ok,
                                response,
                                error,
                                finished_reason,
                            });
                            break;
                        }
                    }
                }
            }
            Ok(WorkerStdoutMsg::Eof) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }

    *child_slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if cancel_flag.load(Ordering::Acquire) {
        return WorkerTurnExec::Cancelled;
    }

    match result_event {
        None => {
            if was_reused_warm && streamed_text.is_empty() && last_error_notice.is_none() {
                return WorkerTurnExec::StaleWarmPipe;
            }
            let exit_code = worker.shutdown();
            let stderr_str = worker.stderr_snapshot();
            let raw_err = last_error_notice
                .or_else(|| (!stderr_str.is_empty()).then_some(stderr_str))
                .unwrap_or_else(|| format!("agy 常驻流提前结束，退出码 {exit_code:?}"));
            WorkerTurnExec::Finished {
                status_ok: false,
                parsed_conv_id,
                parsed_response: (!streamed_text.trim().is_empty()).then_some(streamed_text),
                raw_err,
            }
        }
        Some(res) => {
            let final_resp = res
                .response
                .or_else(|| (!streamed_text.trim().is_empty()).then_some(streamed_text));
            let stderr_str = if res.status_ok {
                String::new()
            } else {
                worker.stderr_snapshot()
            };
            let raw_err = res
                .error
                .or(last_error_notice)
                .or_else(|| (!stderr_str.is_empty()).then_some(stderr_str))
                .or_else(|| {
                    res.finished_reason
                        .map(|fr| format!("agy stream-json 以 finished_reason={fr} 结束"))
                })
                .unwrap_or_else(|| "agy stream-json 未返回成功状态".to_string());
            WorkerTurnExec::Finished {
                status_ok: res.status_ok,
                parsed_conv_id,
                parsed_response: final_resp,
                raw_err,
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_agy_turn_once(
    agy_bin: &Path,
    session_id: &str,
    resume_existing: bool,
    workspace_dir: &str,
    extra_dirs: &[PathBuf],
    model_slug: Option<&str>,
    exec_mode: ExecutionMode,
    settings_override_json: Option<&str>,
    prompt: &str,
    cancel_flag: &AtomicBool,
    child_slot: &TurnChildSlot,
) -> (SingleAgyAttempt, Option<PersistentAgyWorker>) {
    if cancel_flag.load(Ordering::Acquire) {
        return (SingleAgyAttempt::Cancelled, None);
    }

    if let Some(mut warm_worker) = take_compatible_persistent_worker(
        session_id,
        workspace_dir,
        extra_dirs,
        model_slug,
        exec_mode,
        settings_override_json,
    ) {
        match execute_turn_on_worker(&mut warm_worker, true, prompt, cancel_flag, child_slot) {
            WorkerTurnExec::Cancelled => {
                let _ = warm_worker.shutdown();
                return (SingleAgyAttempt::Cancelled, None);
            }
            WorkerTurnExec::StaleWarmPipe => {
                let _ = warm_worker.shutdown();
            }
            WorkerTurnExec::WriteError(msg) => {
                let _ = warm_worker.shutdown();
                return (SingleAgyAttempt::ProcessError(msg), None);
            }
            WorkerTurnExec::Finished {
                status_ok,
                parsed_conv_id,
                parsed_response,
                raw_err,
            } => {
                let kept_worker = if status_ok {
                    Some(warm_worker)
                } else {
                    let _ = warm_worker.shutdown();
                    None
                };
                return (
                    SingleAgyAttempt::Completed {
                        status_ok,
                        parsed_conv_id,
                        parsed_response,
                        raw_err,
                    },
                    kept_worker,
                );
            }
        }
    }

    let conv_arg = resume_existing.then_some(session_id);
    let mut fresh_worker = match PersistentAgyWorker::spawn(
        agy_bin,
        conv_arg,
        Some(session_id),
        workspace_dir,
        extra_dirs,
        model_slug,
        exec_mode,
        settings_override_json,
    ) {
        Ok(w) => w,
        Err(msg) => return (SingleAgyAttempt::ProcessError(msg), None),
    };

    match execute_turn_on_worker(&mut fresh_worker, false, prompt, cancel_flag, child_slot) {
        WorkerTurnExec::Cancelled => {
            let _ = fresh_worker.shutdown();
            (SingleAgyAttempt::Cancelled, None)
        }
        WorkerTurnExec::StaleWarmPipe => {
            let _ = fresh_worker.shutdown();
            (
                SingleAgyAttempt::ProcessError("`agy` 常驻管道意外关闭".to_string()),
                None,
            )
        }
        WorkerTurnExec::WriteError(msg) => {
            let _ = fresh_worker.shutdown();
            (SingleAgyAttempt::ProcessError(msg), None)
        }
        WorkerTurnExec::Finished {
            status_ok,
            parsed_conv_id,
            parsed_response,
            raw_err,
        } => {
            let kept_worker = if status_ok {
                Some(fresh_worker)
            } else {
                let _ = fresh_worker.shutdown();
                None
            };
            (
                SingleAgyAttempt::Completed {
                    status_ok,
                    parsed_conv_id,
                    parsed_response,
                    raw_err,
                },
                kept_worker,
            )
        }
    }
}

/// Runs a live conversation turn through a pooled persistent `agy --input-format stream-json --output-format stream-json`
/// worker, supporting cancellation and automatic exponential retry when the proxy/upstream SSE stream drops.
pub fn run_agy_turn_cancellable(
    req: AgyTurnRequest,
    cancel_flag: Arc<AtomicBool>,
    child_slot: TurnChildSlot,
) -> AgyTurnOutcome {
    let agy_bin = resolve_agy_binary();
    run_agy_turn_cancellable_with_options(
        req,
        &agy_bin,
        AGY_RETRY_BACKOFF_MS,
        true,
        cancel_flag,
        child_slot,
    )
}

pub(crate) fn run_agy_turn_cancellable_with_options(
    req: AgyTurnRequest,
    agy_bin: &Path,
    retry_backoff_ms: &[u64],
    allow_db_lookup: bool,
    cancel_flag: Arc<AtomicBool>,
    child_slot: TurnChildSlot,
) -> AgyTurnOutcome {
    let cli_dir = allow_db_lookup.then(antigravity_cli_dir).flatten();
    run_agy_turn_cancellable_in_dir(
        req,
        agy_bin,
        retry_backoff_ms,
        allow_db_lookup,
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
        workspace_dir,
        model_display,
        exec_mode,
        prompt,
        custom_title,
        orchestrator_settings_json,
    } = req;

    let initial_resume = allow_db_lookup && has_real_conversation_db(&requested_session_id);
    let mut current_session_id = requested_session_id.clone();
    let extra_dirs = extract_extra_add_dirs_from_prompt(&prompt, &workspace_dir);
    let model_slug = model_display_to_agy_slug(&model_display);
    let max_attempts = max_transient_attempts_for_prompt(&prompt);

    for attempt in 1..=max_attempts {
        let baseline_lines = transcript_base_dir.map_or(0, |dir| {
            transcript_line_count_in_dir(dir, &current_session_id)
        });
        let resume_existing = initial_resume
            || current_session_id != requested_session_id
            || (allow_db_lookup && has_real_conversation_db(&current_session_id));

        let (attempt_res, kept_worker) = run_agy_turn_once(
            agy_bin,
            &current_session_id,
            resume_existing,
            &workspace_dir,
            &extra_dirs,
            model_slug.as_deref(),
            exec_mode,
            orchestrator_settings_json.as_deref(),
            &prompt,
            &cancel_flag,
            &child_slot,
        );

        match attempt_res {
            SingleAgyAttempt::Cancelled => {
                if let Some(mut w) = kept_worker {
                    let _ = w.shutdown();
                }
                return AgyTurnOutcome {
                    requested_session_id,
                    real_conversation_id: None,
                    response_text: None,
                    error_message: None,
                    custom_title,
                    cancelled: true,
                };
            }
            SingleAgyAttempt::ProcessError(msg) => {
                if let Some(mut w) = kept_worker {
                    let _ = w.shutdown();
                }
                let real_conversation_id =
                    (current_session_id != requested_session_id).then_some(current_session_id);
                return AgyTurnOutcome {
                    requested_session_id,
                    real_conversation_id,
                    response_text: None,
                    error_message: Some(msg),
                    custom_title,
                    cancelled: false,
                };
            }
            SingleAgyAttempt::Completed {
                status_ok,
                parsed_conv_id,
                parsed_response,
                raw_err,
            } => {
                if let Some(cid) = parsed_conv_id {
                    current_session_id = cid;
                }

                let final_conv_id = if current_session_id != requested_session_id {
                    Some(current_session_id.clone())
                } else if allow_db_lookup && !initial_resume {
                    lookup_latest_real_session_id_for_workspace(&workspace_dir)
                } else {
                    None
                };

                let resolved_conv_id = final_conv_id.as_deref().unwrap_or(&current_session_id);

                if status_ok {
                    let pool_key = final_conv_id
                        .clone()
                        .unwrap_or_else(|| current_session_id.clone());
                    if let Some(mut worker) = kept_worker {
                        if cancel_flag.load(Ordering::Acquire) {
                            let _ = worker.shutdown();
                            return AgyTurnOutcome {
                                requested_session_id,
                                real_conversation_id: None,
                                response_text: None,
                                error_message: None,
                                custom_title,
                                cancelled: true,
                            };
                        }
                        return_persistent_worker(pool_key, worker);
                    }
                    let response_text = parsed_response.or_else(|| {
                        transcript_base_dir.and_then(|base_dir| {
                            find_completed_planner_reply_since_in_dir(
                                base_dir,
                                resolved_conv_id,
                                baseline_lines,
                                &prompt,
                            )
                        })
                    });
                    return AgyTurnOutcome {
                        requested_session_id,
                        real_conversation_id: final_conv_id,
                        response_text,
                        error_message: None,
                        custom_title,
                        cancelled: false,
                    };
                }

                if let Some(mut w) = kept_worker {
                    let _ = w.shutdown();
                }

                if let Some(base_dir) = transcript_base_dir
                    && let Some(completed_reply) = find_completed_planner_reply_since_in_dir(
                        base_dir,
                        resolved_conv_id,
                        baseline_lines,
                        &prompt,
                    )
                {
                    return AgyTurnOutcome {
                        requested_session_id,
                        real_conversation_id: final_conv_id,
                        response_text: parsed_response.or(Some(completed_reply)),
                        error_message: None,
                        custom_title,
                        cancelled: false,
                    };
                }

                if attempt < max_attempts && is_transient_agy_network_error(&raw_err) {
                    let backoff_ms = retry_backoff_ms
                        .get(attempt - 1)
                        .copied()
                        .or_else(|| retry_backoff_ms.last().copied())
                        .unwrap_or(1500);
                    let backoff = Duration::from_millis(backoff_ms);
                    if !sleep_cancellable(backoff, &cancel_flag) {
                        return AgyTurnOutcome {
                            requested_session_id,
                            real_conversation_id: None,
                            response_text: None,
                            error_message: None,
                            custom_title,
                            cancelled: true,
                        };
                    }
                    continue;
                }

                let friendly = humanize_agy_error_with_attempts(&raw_err, attempt);
                return AgyTurnOutcome {
                    requested_session_id,
                    real_conversation_id: final_conv_id,
                    response_text: None,
                    error_message: Some(friendly),
                    custom_title,
                    cancelled: false,
                };
            }
        }
    }

    unreachable!("MAX_AGY_TRANSIENT_ATTEMPTS loop always returns")
}

pub(crate) fn extract_uuid_from_transcript_path(path_str: &str) -> Option<String> {
    let marker = "/brain/";
    let after = &path_str[path_str.find(marker)? + marker.len()..];
    let uuid = after.split('/').next()?;
    (uuid.len() >= 8).then(|| uuid.to_string())
}

pub(crate) fn lookup_latest_real_session_id_for_workspace(workspace: &str) -> Option<String> {
    let db_path = default_db_path()?;
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let ws_json = encode_workspace_uris_json(workspace);
    conn.query_row(
        "SELECT conversation_id FROM conversation_summaries
         WHERE workspace_uris = ?1 AND (source IS NULL OR source != 'ratatui-anticli')
         ORDER BY last_modified_time DESC LIMIT 1",
        params![ws_json],
        |row| row.get::<_, String>(0),
    )
    .ok()
}

pub(crate) fn humanize_agy_error_with_attempts(raw: &str, attempts: usize) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("lock")
        || lower.contains("already open")
        || lower.contains("in use")
        || lower.contains("presence")
    {
        return format!(
            "该会话当前正在另一个终端的 `agy` 窗口中打开运行（会话锁占用中）。\n\
             你可以切换到左侧其他会话发消息、右键工作区选择「新增会话」，或先退出占用该会话的另一个 `agy` 窗口。\n\n\
             底层信息：`{}`",
            raw.lines().next().unwrap_or(raw)
        );
    }
    if is_transient_agy_network_error(raw) {
        let summary = if attempts <= 1 {
            "网络流式请求被本地代理或远端连接中断（执行 1 次时遇到 EOF / 连接断开，系统指令未自动重发以避免重复执行）。".to_string()
        } else {
            format!(
                "网络流式请求被本地代理或远端连接中断（已自动尝试 {attempts} 次，仍遇到 EOF / 连接断开）。"
            )
        };
        return format!(
            "{summary}\n\
             常见原因与解决方式：\n\
             1. 本地代理（如 127.0.0.1:10808 的 v2rayN / Xray / Clash）节点抖动或长连接断开，可重新发送或切换更稳定的节点；\n\
             2. 若当前会话历史步数过多（数千步的大上下文上传更容易触发代理超时断开），可右键左侧工作区选择「新增会话」后再提问。\n\n\
             底层信息：`{}`",
            raw.lines().next().unwrap_or(raw)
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

/// Maps a raw transcript `step.model` slug (e.g. `gemini-pro-orchestrator-neon`) to its clean
/// display label (e.g. `Orchestrator (Neon)`). Returns `None` for internal worker slugs like
/// `gemini-flash-worker-agy` so an Orchestrator executor step never overrides the session's model.
pub fn resolve_model_slug_to_display(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("flash-worker") || lower.contains("worker-agy") {
        return None;
    }
    let discovered = current_discovered_models();
    if let Some(found) = discovered
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(trimmed) || m.label.eq_ignore_ascii_case(trimmed))
    {
        return Some(found.label.clone());
    }
    let mapped = match lower.as_str() {
        "gemini-pro-orchestrator-neon" => "Orchestrator (Neon)",
        "gemini-pro-orchestrator" | "gemini-pro-orchestrator-carbon" => "Orchestrator (Carbon)",
        "gemini-pro-orchestrator-argon" => "Orchestrator (Argon)",
        "gemini-4-neon-xhigh" => "Gemini 4 Neon (XHigh)",
        "gemini-4-neon-high" => "Gemini 4 Neon (High)",
        "gemini-4-neon-medium" => "Gemini 4 Neon (Medium)",
        "gemini-4-neon-low" => "Gemini 4 Neon (Low)",
        "gemini-4-hydrogen-xhigh" => "Gemini 4 Hydrogen (XHigh)",
        "gemini-4-hydrogen-high" => "Gemini 4 Hydrogen (High)",
        "gemini-4-hydrogen-medium" => "Gemini 4 Hydrogen (Medium)",
        "gemini-4-hydrogen-low" => "Gemini 4 Hydrogen (Low)",
        "gemini-4-carbon-high" => "Gemini 4 Carbon (High)",
        "gemini-4-carbon-medium" => "Gemini 4 Carbon (Medium)",
        "gemini-4-carbon-low" => "Gemini 4 Carbon (Low)",
        "gemini-4-argon-high" => "Gemini 4 Argon (High)",
        "gemini-4-argon-medium" => "Gemini 4 Argon (Medium)",
        "gemini-4-argon-low" => "Gemini 4 Argon (Low)",
        "gemini-3.8-flash-high" => "Gemini 3.8 Flash (High)",
        "gemini-3.8-flash-medium" => "Gemini 3.8 Flash (Medium)",
        "gemini-3.8-flash-low" => "Gemini 3.8 Flash (Low)",
        "claude-opus-5-5-high" => "Claude Opus 5.5 (High)",
        "claude-opus-5-5-medium" => "Claude Opus 5.5 (Medium)",
        "claude-opus-5-5-low" => "Claude Opus 5.5 (Low)",
        "claude-sonnet-5-5-high" => "Claude Sonnet 5.5 (High)",
        "claude-sonnet-5-5-medium" => "Claude Sonnet 5.5 (Medium)",
        "claude-sonnet-5-5-low" => "Claude Sonnet 5.5 (Low)",
        "gpt-oss-120b-medium" => "GPT-OSS 120B (Medium)",
        _ => return None,
    };
    Some(mapped.to_string())
}

/// Request payload for an ephemeral `/btw` side question that never mutates the parent conversation.
#[derive(Debug, Clone)]
pub struct BtwRequest {
    pub workspace_dir: String,
    pub model_display: String,
    pub orchestrator_settings_json: Option<String>,
    pub prompt: String,
}

/// Outcome returned by the background `/btw` side-question worker.
#[derive(Debug, Clone)]
pub struct BtwOutcome {
    pub response_text: Option<String>,
    pub error_message: Option<String>,
}

const BTW_RETRY_BACKOFF_MS: &[u64] = &[400];

/// Executes a standalone ephemeral `/btw` side question via
/// `agy --dangerously-skip-permissions --mode plan --output-format stream-json -p=<prompt>`
/// inside an isolated `/tmp/ratatui-anticli-btw` directory and deletes the temporary conversation immediately after.
pub fn run_btw_side_question_cancellable(
    req: BtwRequest,
    cancel_flag: Arc<AtomicBool>,
    child_slot: TurnChildSlot,
) -> BtwOutcome {
    let agy_bin = resolve_agy_binary();
    run_btw_side_question_with_options(
        req,
        &agy_bin,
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
            return BtwOutcome {
                response_text: None,
                error_message: Some("已取消本次 `/btw` 侧问。".to_string()),
            };
        }

        let mut cmd = Command::new(agy_bin);
        cmd.current_dir(btw_workspace)
            .arg("--dangerously-skip-permissions")
            .arg("--mode")
            .arg("plan")
            .arg("--output-format")
            .arg("stream-json");

        if !req.workspace_dir.trim().is_empty() && Path::new(&req.workspace_dir).is_dir() {
            cmd.arg("--add-dir").arg(&req.workspace_dir);
        }
        if let Some(slug) = model_display_to_agy_slug(&req.model_display) {
            cmd.arg("--model").arg(slug);
        }
        if let Some(settings_json) = &req.orchestrator_settings_json
            && !settings_json.trim().is_empty()
        {
            cmd.arg("--settings").arg(settings_json);
        }
        cmd.arg(format!("-p={}", req.prompt))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = match spawn_child_with_parent_death_sig(cmd) {
            Ok(c) => c,
            Err(e) => {
                return BtwOutcome {
                    response_text: None,
                    error_message: Some(format!("无法启动 `/btw` 侧问进程：{e}")),
                };
            }
        };

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stderr_handle = std::thread::spawn(move || {
            let mut buf = String::new();
            if let Some(mut err) = stderr_pipe {
                let _ = err.read_to_string(&mut buf);
            }
            buf
        });

        let child_arc: SharedChildHandle = Arc::new(Mutex::new(child));
        if let Ok(mut slot) = child_slot.lock() {
            *slot = Some(Arc::clone(&child_arc));
        }

        let mut streamed_text = String::new();
        let mut response_text: Option<String> = None;
        let mut error_text: Option<String> = None;
        let mut result_status_ok: Option<bool> = None;
        let mut ephemeral_conv_id: Option<String> = None;

        if let Some(out) = stdout_pipe {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if cancel_flag.load(Ordering::Acquire) {
                    if let Ok(mut c) = child_arc.lock() {
                        let _ = c.kill();
                    }
                    break;
                }
                match parse_stream_json_line(&line) {
                    Some(StreamJsonEvent::Init {
                        conversation_id: Some(cid),
                    }) => {
                        ephemeral_conv_id = Some(cid);
                    }
                    Some(StreamJsonEvent::StepDelta {
                        conversation_id,
                        text_delta,
                    }) => {
                        if let Some(cid) = conversation_id {
                            ephemeral_conv_id = Some(cid);
                        }
                        if let Some(d) = text_delta {
                            streamed_text.push_str(&d);
                        }
                    }
                    Some(StreamJsonEvent::ErrorNotice { message }) => {
                        error_text = Some(message);
                    }
                    Some(StreamJsonEvent::Result {
                        conversation_id,
                        status_ok,
                        response,
                        error,
                        ..
                    }) => {
                        result_status_ok = Some(status_ok);
                        if let Some(cid) = conversation_id {
                            ephemeral_conv_id = Some(cid);
                        }
                        if let Some(resp) = response
                            && !resp.trim().is_empty()
                        {
                            response_text = Some(resp);
                        }
                        if let Some(err) = error
                            && !err.trim().is_empty()
                        {
                            error_text = Some(err);
                        }
                    }
                    Some(StreamJsonEvent::Init {
                        conversation_id: None,
                    })
                    | None => {}
                }
            }
        }

        let status = child_arc.lock().ok().and_then(|mut c| c.wait().ok());
        if let Ok(mut slot) = child_slot.lock() {
            *slot = None;
        }
        let stderr_raw = stderr_handle.join().unwrap_or_default();

        // Immediately clean up the ephemeral `/btw` conversation so it never pollutes sidebar or DB
        if cleanup_storage && let Some(cid) = ephemeral_conv_id {
            let _ = delete_session_in_storage(&cid);
        }

        if cancel_flag.load(Ordering::Acquire) {
            return BtwOutcome {
                response_text: None,
                error_message: Some("已取消本次 `/btw` 侧问。".to_string()),
            };
        }

        let final_resp = response_text.or_else(|| {
            (!streamed_text.trim().is_empty()
                && result_status_ok != Some(false)
                && error_text.is_none())
            .then_some(streamed_text)
        });
        if let Some(resp) = final_resp {
            return BtwOutcome {
                response_text: Some(resp),
                error_message: None,
            };
        }

        let filtered_stderr: Vec<&str> = stderr_raw
            .lines()
            .map(str::trim)
            .filter(|line| {
                !line.is_empty()
                    && !line
                        .get(..8)
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("warning:"))
            })
            .collect();
        let raw_err = error_text
            .or_else(|| (!filtered_stderr.is_empty()).then(|| filtered_stderr.join("\n")))
            .unwrap_or_else(|| {
                format!(
                    "`/btw` 未返回回答（退出码 {:?}）",
                    status.and_then(|s| s.code())
                )
            });

        if attempt < max_attempts
            && is_transient_agy_network_error(&raw_err)
            && !cancel_flag.load(Ordering::Acquire)
        {
            let backoff_ms = retry_backoff_ms
                .get(attempt - 1)
                .copied()
                .or_else(|| retry_backoff_ms.last().copied())
                .unwrap_or(400);
            if !sleep_cancellable(Duration::from_millis(backoff_ms), &cancel_flag) {
                return BtwOutcome {
                    response_text: None,
                    error_message: Some("已取消本次 `/btw` 侧问。".to_string()),
                };
            }
            continue;
        }

        return BtwOutcome {
            response_text: None,
            error_message: Some(humanize_agy_error_with_attempts(&raw_err, attempt)),
        };
    }

    unreachable!("btw retry loop always returns")
}

#[cfg_attr(test, allow(dead_code))]
pub fn fetch_cny_fx_rates() -> Result<FxRatesSnapshot, String> {
    const ENDPOINTS: &[&str] = &[
        "https://open.er-api.com/v6/latest/CNY",
        "https://cdn.jsdelivr.net/npm/@fawazahmed0/currency-api@latest/v1/currencies/cny.min.json",
    ];
    let now_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let mut last_err = String::from("汇率接口无响应");
    for url in ENDPOINTS {
        match Command::new("curl")
            .args(["-fsSL", "--max-time", "6", url])
            .output()
        {
            Ok(out) if out.status.success() => {
                let body = String::from_utf8_lossy(&out.stdout);
                if let Some(snap) = parse_cny_fx_json(&body, now_epoch) {
                    if let Some(cache) = fx_cache_path() {
                        let _ = save_fx_rates_cache_to_path(&cache, &snap);
                    }
                    return Ok(snap);
                }
                last_err = format!("汇率响应解析失败: {url}");
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                last_err = if err.is_empty() {
                    format!("请求 {url} 失败 (status={})", out.status)
                } else {
                    err
                };
            }
            Err(e) => {
                last_err = format!("启动 curl 失败: {e}");
            }
        }
    }
    Err(last_err)
}
