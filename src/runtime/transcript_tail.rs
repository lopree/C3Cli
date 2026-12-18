use crate::app::{ChatMessage, MessageRole};
use crate::domain::{
    CLEAR_MEMORY_DIVIDER_TEXT, ExecutionMode, LiveChecklistItem, LiveStepState, LiveToolStep,
    LiveTurnActivity, ModelTokenSummary, QuotaBucket, QuotaInfo, SessionItem, SessionSegmentEntry,
    SessionTokenSummary, SessionTranscript, TokenBucketTotals, TokenUsageSummary, TranscriptStamp,
    estimate_step_cost_nanodollars, extract_model_selection, extract_user_request,
    fallback_messages_for_session, format_iso_local_datetime, local_ymd_days_ago,
    normalize_model_stat_name, parse_iso8601_to_epoch, today_local_ymd_str,
};
use crate::runtime::agy_pool::{
    COMPACT_CHECKPOINT_DONE_REPLY, COMPANION_AGENT_NAME, is_compact_slash_prompt,
    is_transient_agy_network_error, resolve_agy_binary, resolve_model_slug_to_display,
    spawn_pipe_bytes, spawn_with_etxtbsy_retry, terminate_child_process_group,
};
use crate::runtime::antigravity_cli_dir;
use crate::runtime::ask_bridge::RATATUI_ASK_ANSWER_PREFIX;
use crate::runtime::json_store::save_json_atomic;
use crate::runtime::workspace_scan::resolve_companion_agent_identity;
use rusqlite::{Connection, OpenFlags, params};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default)]
pub struct StatuslineSnapshot {
    pub quota: QuotaInfo,
    pub conversation_id: Option<String>,
    pub total_output_tokens: Option<u64>,
    pub stamp: Option<TranscriptStamp>,
}

pub(crate) const STATUSLINE_JSON_PATH: &str = "/tmp/antigravity_statusline_stdin.json";

pub(crate) fn quota_cache_path() -> Option<PathBuf> {
    crate::runtime::json_store::QUOTA_CACHE_STORE.path()
}

pub(crate) fn path_stamp(path: &Path) -> Option<TranscriptStamp> {
    let m = fs::metadata(path).ok()?;
    Some((m.len(), m.modified().ok()?))
}

pub fn check_statusline_stamp() -> Option<TranscriptStamp> {
    check_statusline_stamp_from_paths(
        Path::new(STATUSLINE_JSON_PATH),
        quota_cache_path().as_deref(),
    )
}

pub(crate) fn check_statusline_stamp_from_paths(
    statusline_path: &Path,
    cache_path: Option<&Path>,
) -> Option<TranscriptStamp> {
    match (path_stamp(statusline_path), cache_path.and_then(path_stamp)) {
        (Some((l1, t1)), Some((l2, t2))) => {
            Some((l1.wrapping_mul(1_000_003).wrapping_add(l2), t1.max(t2)))
        }
        (Some(s), None) | (None, Some(s)) => Some(s),
        (None, None) => None,
    }
}

#[cfg(test)]
pub fn parse_quota_from_json_str(raw: &str) -> QuotaInfo {
    serde_json::from_str::<Value>(raw)
        .map(|v| parse_quota_from_value(&v))
        .unwrap_or_default()
}

pub(crate) fn parse_quota_bucket(obj: &Map<String, Value>) -> QuotaBucket {
    QuotaBucket {
        remaining_fraction: obj.get("remaining_fraction").and_then(Value::as_f64),
        remaining_amount: obj.get("remaining_amount").and_then(Value::as_i64),
        reset_in_seconds: obj.get("reset_in_seconds").and_then(Value::as_i64),
        reset_epoch_secs: obj
            .get("reset_epoch_secs")
            .and_then(Value::as_i64)
            .or_else(|| {
                obj.get("reset_time")
                    .and_then(Value::as_str)
                    .and_then(parse_iso8601_to_epoch)
            }),
    }
}

pub(crate) fn parse_quota_from_value(val: &Value) -> QuotaInfo {
    if let Some(q) = val.get("quota").and_then(Value::as_object) {
        let pick = |keys: &[&str]| {
            keys.iter()
                .find_map(|k| q.get(*k).and_then(Value::as_object).map(parse_quota_bucket))
        };
        let info = QuotaInfo {
            gemini_5h: pick(&["gemini-5h", "5h"]),
            gemini_weekly: pick(&["gemini-weekly", "weekly"]),
            third_party_5h: pick(&["3p-5h", "claude-5h"]),
            third_party_weekly: pick(&["3p-weekly", "claude-weekly"]),
        };
        if info.has_any_bucket() {
            return info;
        }
    }

    let mut info = QuotaInfo::default();
    let groups = val
        .get("command")
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("groups"))
        .or_else(|| val.get("groups"))
        .and_then(Value::as_array);
    for group in groups.into_iter().flatten() {
        let is_gem = group
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("gemini");
        for obj in group
            .get("buckets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
        {
            let bucket = parse_quota_bucket(obj);
            let id = obj.get("id").and_then(Value::as_str).unwrap_or("");
            let win = obj.get("window").and_then(Value::as_str).unwrap_or("");
            match (id, win) {
                ("gemini-5h", _) => info.gemini_5h = Some(bucket),
                ("gemini-weekly", _) => info.gemini_weekly = Some(bucket),
                ("3p-5h" | "claude-5h", _) => info.third_party_5h = Some(bucket),
                ("3p-weekly" | "claude-weekly", _) => info.third_party_weekly = Some(bucket),
                (_, "5h") if is_gem => info.gemini_5h = Some(bucket),
                (_, "weekly") if is_gem => info.gemini_weekly = Some(bucket),
                (_, "5h") => info.third_party_5h = Some(bucket),
                (_, "weekly") => info.third_party_weekly = Some(bucket),
                _ => {}
            }
        }
    }
    info
}

pub(crate) fn write_quota_cache_atomic(cache_path: &Path, quota: &QuotaInfo) -> io::Result<()> {
    if let Some(parent) = cache_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut map = Map::new();
    for (k, b) in [
        ("gemini-5h", &quota.gemini_5h),
        ("gemini-weekly", &quota.gemini_weekly),
        ("3p-5h", &quota.third_party_5h),
        ("3p-weekly", &quota.third_party_weekly),
    ] {
        if let Some(b) = b {
            map.insert(
                k.to_string(),
                json!({
                    "remaining_fraction": b.remaining_fraction,
                    "remaining_amount": b.remaining_amount,
                    "reset_in_seconds": b.reset_in_seconds,
                    "reset_epoch_secs": b.reset_epoch_secs,
                }),
            );
        }
    }
    save_json_atomic(
        cache_path,
        &json!({ "updated_at_epoch": now_secs, "quota": Value::Object(map) }),
    )
}

pub(crate) fn read_quota_file(path: &Path) -> Option<(Option<SystemTime>, Value, QuotaInfo)> {
    let mtime = fs::metadata(path).ok().and_then(|m| m.modified().ok());
    let val = serde_json::from_str::<Value>(&fs::read_to_string(path).ok()?).ok()?;
    let quota = parse_quota_from_value(&val);
    Some((mtime, val, quota))
}

pub fn load_statusline_snapshot() -> StatuslineSnapshot {
    load_statusline_snapshot_from_paths(
        Path::new(STATUSLINE_JSON_PATH),
        quota_cache_path().as_deref(),
    )
}

pub(crate) fn load_statusline_snapshot_from_paths(
    statusline_path: &Path,
    cache_path: Option<&Path>,
) -> StatuslineSnapshot {
    let tmp_entry = read_quota_file(statusline_path);
    let cache_entry = cache_path.and_then(read_quota_file);
    let conversation_id = tmp_entry.as_ref().and_then(|(_, v, _)| {
        v.get("conversation_id")
            .or_else(|| v.get("session_id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });
    let total_output_tokens = tmp_entry.as_ref().and_then(|(_, v, _)| {
        v.get("context_window")
            .and_then(|cw| cw.get("total_output_tokens"))
            .and_then(Value::as_u64)
    });
    let tmp_q = tmp_entry
        .as_ref()
        .map(|(m, _, q)| (*m, q))
        .filter(|(_, q)| q.has_any_bucket());
    let cache_q = cache_entry
        .as_ref()
        .map(|(m, _, q)| (*m, q))
        .filter(|(_, q)| q.has_any_bucket());
    let quota = match (tmp_q, cache_q) {
        (Some((Some(tm), qt)), Some((Some(cm), qc))) => {
            if tm > cm {
                if let Some(cp) = cache_path {
                    let _ = write_quota_cache_atomic(cp, qt);
                }
                qt.clone()
            } else {
                qc.clone()
            }
        }
        (Some((_, qt)), Some(_)) => qt.clone(),
        (Some((tm, qt)), None) => {
            if let Some(cp) = cache_path {
                let cm = fs::metadata(cp).ok().and_then(|m| m.modified().ok());
                if cm.is_none() || matches!((tm, cm), (Some(t), Some(c)) if t > c) {
                    let _ = write_quota_cache_atomic(cp, qt);
                }
            }
            qt.clone()
        }
        (None, Some((_, qc))) => qc.clone(),
        (None, None) => QuotaInfo::default(),
    };
    StatuslineSnapshot {
        quota,
        conversation_id,
        total_output_tokens,
        stamp: check_statusline_stamp_from_paths(statusline_path, cache_path),
    }
}

pub fn load_quota_info() -> QuotaInfo {
    load_statusline_snapshot().quota
}

static QUOTA_REFRESH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static LAST_QUOTA_REFRESH_ERROR: OnceLock<Mutex<Option<String>>> = OnceLock::new();

struct QuotaRefreshGuard;
impl Drop for QuotaRefreshGuard {
    fn drop(&mut self) {
        QUOTA_REFRESH_IN_FLIGHT.store(false, Ordering::Release);
    }
}

pub fn is_quota_refresh_in_flight() -> bool {
    QUOTA_REFRESH_IN_FLIGHT.load(Ordering::Acquire)
}

pub fn last_quota_refresh_error() -> Option<String> {
    LAST_QUOTA_REFRESH_ERROR
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|g| g.clone())
}

fn set_last_quota_refresh_error(err: Option<String>) {
    if let Ok(mut g) = LAST_QUOTA_REFRESH_ERROR
        .get_or_init(|| Mutex::new(None))
        .lock()
    {
        *g = err;
    }
}

enum QuotaProbeError {
    Transient(String),
    UnsupportedSubcommand(String),
    Permanent(String),
}

impl QuotaProbeError {
    fn into_message(self) -> String {
        match self {
            Self::Transient(m) | Self::UnsupportedSubcommand(m) | Self::Permanent(m) => m,
        }
    }
}

fn parse_quota_from_output_str(raw: &str) -> Option<QuotaInfo> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        let q = parse_quota_from_value(&val);
        if q.has_any_bucket() {
            return Some(q);
        }
    }
    for line in trimmed.lines().rev() {
        let s = line.trim();
        if s.starts_with('{')
            && let Ok(val) = serde_json::from_str::<Value>(s)
        {
            let q = parse_quota_from_value(&val);
            if q.has_any_bucket() {
                return Some(q);
            }
        }
    }
    None
}

fn extract_json_error_hint(raw: &str) -> Option<String> {
    for line in raw.trim().lines().rev() {
        let s = line.trim();
        if s.starts_with('{')
            && let Ok(val) = serde_json::from_str::<Value>(s)
            && let Some(err) = val
                .get("error")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|e| !e.is_empty())
        {
            return Some(err.to_string());
        }
    }
    None
}

#[cfg(not(test))]
pub fn clear_quota_cache_file() {
    if let Some(p) = quota_cache_path() {
        let _ = fs::remove_file(p);
    }
    set_last_quota_refresh_error(None);
}

fn is_non_retryable_quota_auth_error(lower: &str) -> bool {
    [
        "not logged into",
        "unauthenticated",
        "permission denied",
        "permission_denied",
        "non_retryable_quota_exceeded",
        "run /logout to sign in with another account",
        "429",
        "rate limit",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

/// Runs one headless quota probe (`agy usage --json` or `agy -p /usage --output-format json`).
/// Streams stdout line-by-line so valid JSON is accepted immediately without waiting for `agy`'s
/// 5-second language-server shutdown timeout.
fn run_agy_quota_probe(
    agy_bin: &Path,
    args: &[&str],
    timeout: Duration,
    allow_subcommand_fallback: bool,
) -> Result<QuotaInfo, QuotaProbeError> {
    let label = if args.first() == Some(&"usage") {
        "`agy usage --json`"
    } else {
        "`agy -p /usage`"
    };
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
        .map_err(|e| QuotaProbeError::Permanent(format!("无法启动 {label} 获取配额：{e}")))?;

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
                if let Some(quota) = parse_quota_from_output_str(&line) {
                    drop(rx);
                    terminate_child_process_group(&mut child, true);
                    let _ = out_h.join();
                    let _ = err_h.join();
                    return Ok(quota);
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
        let _ = err_h.join();
        if let Some(quota) = parse_quota_from_output_str(&all_stdout) {
            return Ok(quota);
        }
        return Err(QuotaProbeError::Transient(format!("{label} 获取配额超时")));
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
    let stderr_str = String::from_utf8_lossy(&stderr_bytes);

    if let Some(quota) = parse_quota_from_output_str(&all_stdout) {
        return Ok(quota);
    }

    let json_err = extract_json_error_hint(&all_stdout);
    let stderr_hint = stderr_str.lines().next().unwrap_or("").trim();
    let hint = json_err.as_deref().unwrap_or(stderr_hint);
    let combined = format!("{all_stdout}\n{stderr_str}");
    let combined_lc = combined.to_ascii_lowercase();

    let suffix = if hint.is_empty() {
        String::new()
    } else {
        format!(": {hint}")
    };
    let msg = if all_stdout.trim().is_empty() || json_err.is_some() {
        format!("{label} 获取配额失败（exit {exit_code:?}）{suffix}")
    } else {
        format!("{label} 返回结果缺少有效配额桶（exit {exit_code:?}）{suffix}")
    };

    if is_non_retryable_quota_auth_error(&combined_lc) {
        Err(QuotaProbeError::Permanent(msg))
    } else if is_transient_agy_network_error(&combined) {
        Err(QuotaProbeError::Transient(msg))
    } else if allow_subcommand_fallback && exit_code != Some(0) {
        Err(QuotaProbeError::UnsupportedSubcommand(msg))
    } else if exit_code != Some(0) && all_stdout.trim().is_empty() {
        Err(QuotaProbeError::Transient(msg))
    } else {
        Err(QuotaProbeError::Permanent(msg))
    }
}

/// Fetches live quota buckets headlessly via `agy usage --json` (falling back to `agy -p "/usage"
/// --output-format json`), retrying transient network/proxy errors, and atomically writes `cache_path`.
pub(crate) fn refresh_quota_via_agy_with_paths(
    agy_bin: &Path,
    cache_path: &Path,
    timeout: Duration,
) -> Result<QuotaInfo, String> {
    const MAX_ATTEMPTS: usize = 3;
    let backoff: &[Duration] = if cfg!(test) {
        &[Duration::from_millis(15), Duration::from_millis(30)]
    } else {
        &[Duration::from_millis(800), Duration::from_millis(1600)]
    };
    let mut use_legacy_print_mode = false;
    let mut last_err = String::new();

    for attempt in 1..=MAX_ATTEMPTS {
        let probe_res = if !use_legacy_print_mode {
            match run_agy_quota_probe(agy_bin, &["usage", "--json"], timeout, true) {
                Err(QuotaProbeError::UnsupportedSubcommand(_)) => {
                    use_legacy_print_mode = true;
                    run_agy_quota_probe(
                        agy_bin,
                        &["-p", "/usage", "--output-format", "json"],
                        timeout,
                        false,
                    )
                }
                other => other,
            }
        } else {
            run_agy_quota_probe(
                agy_bin,
                &["-p", "/usage", "--output-format", "json"],
                timeout,
                false,
            )
        };

        match probe_res {
            Ok(quota) => {
                write_quota_cache_atomic(cache_path, &quota)
                    .map_err(|e| format!("写入配额缓存失败：{e}"))?;
                return Ok(quota);
            }
            Err(QuotaProbeError::Transient(msg)) if attempt < MAX_ATTEMPTS => {
                last_err = msg;
                let wait = backoff
                    .get(attempt - 1)
                    .copied()
                    .unwrap_or(Duration::from_secs(1));
                thread::sleep(wait);
            }
            Err(err) => {
                last_err = err.into_message();
                break;
            }
        }
    }
    Err(last_err)
}

pub fn trigger_background_quota_refresh() -> bool {
    let Some(cache_path) = (!cfg!(test)).then(quota_cache_path).flatten() else {
        return false;
    };
    if QUOTA_REFRESH_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    let agy_bin = resolve_agy_binary();
    thread::spawn(move || {
        let _guard = QuotaRefreshGuard;
        match refresh_quota_via_agy_with_paths(&agy_bin, &cache_path, Duration::from_secs(35)) {
            Ok(_) => set_last_quota_refresh_error(None),
            Err(err) => set_last_quota_refresh_error(Some(err)),
        }
    });
    true
}

#[derive(Deserialize)]
pub(crate) struct TranscriptStep {
    #[serde(default)]
    source: String,
    #[serde(rename = "type", default)]
    pub(crate) step_type: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    pub(crate) content: String,
    #[serde(default)]
    thinking: String,
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cache_read_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    model: String,
    #[serde(default)]
    pub(crate) tool_calls: Vec<Value>,
    #[serde(default)]
    truncated_fields: Vec<String>,
}

impl TranscriptStep {
    fn is_user(&self) -> bool {
        self.source == "USER_EXPLICIT" && self.step_type == "USER_INPUT"
    }
    fn is_checkpoint(&self) -> bool {
        self.source == "SYSTEM" && self.step_type == "CHECKPOINT"
    }
    fn is_planner(&self) -> bool {
        self.source == "MODEL" && self.step_type == "PLANNER_RESPONSE"
    }
    fn is_done(&self) -> bool {
        self.status.eq_ignore_ascii_case("DONE")
    }
    fn content_truncated(&self) -> bool {
        self.truncated_fields.iter().any(|f| f == "content")
    }
}

fn for_each_transcript_step(
    path: &Path,
    skip: usize,
    mut f: impl FnMut(usize, TranscriptStep),
) -> Option<()> {
    let file = File::open(path).ok()?;
    for (idx, line) in BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .enumerate()
        .skip(skip)
    {
        if !line.trim().is_empty()
            && let Ok(step) = serde_json::from_str::<TranscriptStep>(&line)
        {
            f(idx, step);
        }
    }
    Some(())
}

pub(crate) struct PendingAssistantTurn {
    has_user_prompt: bool,
    completed: bool,
    thinking_parts: Vec<String>,
    final_answer: Option<(usize, String, bool, String)>,
    fallback_partial: Option<(usize, String, bool, String)>,
}

impl PendingAssistantTurn {
    fn new(has_user_prompt: bool) -> Self {
        Self {
            has_user_prompt,
            completed: false,
            thinking_parts: Vec::new(),
            final_answer: None,
            fallback_partial: None,
        }
    }

    fn flush_into(
        &mut self,
        messages: &mut Vec<ChatMessage>,
        truncated_targets: &mut Vec<(usize, usize, bool)>,
        is_eof: bool,
    ) -> bool {
        if !self.has_user_prompt && self.final_answer.is_none() && self.fallback_partial.is_none() {
            return false;
        }
        if is_eof && self.has_user_prompt && !self.completed {
            return true;
        }
        let chosen = self
            .final_answer
            .take()
            .or_else(|| (!is_eof).then(|| self.fallback_partial.take()).flatten());
        if let Some((line_idx, content, content_truncated, ts)) = chosen {
            let thinking =
                (!self.thinking_parts.is_empty()).then(|| self.thinking_parts.join("\n\n"));
            let msg_idx = messages.len();
            messages.push(ChatMessage {
                role: MessageRole::Assistant,
                timestamp: ts,
                thinking,
                content,
            });
            if content_truncated {
                truncated_targets.push((line_idx, msg_idx, false));
            }
        }
        *self = Self::new(false);
        false
    }
}

pub(crate) fn transcript_path_in_dir(base_dir: &Path, session_id: &str) -> PathBuf {
    base_dir
        .join("brain")
        .join(session_id)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl")
}

pub fn transcript_path_for_session(session_id: &str) -> Option<PathBuf> {
    antigravity_cli_dir().map(|dir| transcript_path_in_dir(&dir, session_id))
}

pub(crate) fn transcript_line_count_in_dir(base_dir: &Path, session_id: &str) -> usize {
    File::open(transcript_path_in_dir(base_dir, session_id))
        .map(|f| BufReader::new(f).lines().count())
        .unwrap_or(0)
}

pub(crate) fn find_completed_planner_reply_since_in_dir(
    base_dir: &Path,
    session_id: &str,
    baseline_lines: usize,
    submitted_prompt: &str,
) -> Option<String> {
    let path = transcript_path_in_dir(base_dir, session_id);
    let mut latest: Option<(usize, String, bool)> = None;
    let mut pending_turn = false;
    let mut is_compact = is_compact_slash_prompt(submitted_prompt);
    let mut ckpt_done = false;

    for_each_transcript_step(&path, baseline_lines, |line_idx, step| {
        if step.is_user() {
            is_compact = is_compact_slash_prompt(&extract_user_request(&step.content));
            ckpt_done = false;
            latest = None;
            pending_turn = true;
        } else if step.is_checkpoint() && step.is_done() {
            if is_compact {
                ckpt_done = true;
                if latest.is_none() {
                    latest = Some((line_idx, COMPACT_CHECKPOINT_DONE_REPLY.to_string(), false));
                }
                pending_turn = false;
            }
        } else if step.is_planner() {
            let is_done = step.is_done();
            let has_tools = !step.tool_calls.is_empty();
            let trunc = step.content_truncated();
            let has_text = !step.content.trim().is_empty() || trunc;
            if is_done && !has_tools && has_text {
                latest = Some((line_idx, step.content.trim().to_string(), trunc));
                pending_turn = false;
            } else if (has_tools || !is_done) && !ckpt_done {
                latest = None;
                pending_turn = true;
            }
        }
    })?;

    if pending_turn {
        return None;
    }
    let (target_idx, mut text, trunc) = latest?;
    if trunc
        && let Ok(f) = File::open(path.with_file_name("transcript_full.jsonl"))
        && let Some(Ok(line)) = BufReader::new(f).lines().nth(target_idx)
        && let Ok(full_step) = serde_json::from_str::<TranscriptStep>(&line)
        && !full_step.content.trim().is_empty()
    {
        text = full_step.content.trim().to_string();
    }
    (!text.trim().is_empty()).then_some(text)
}

pub fn check_session_transcript_stamp(session_id: &str) -> Option<TranscriptStamp> {
    path_stamp(&transcript_path_for_session(session_id)?)
}

pub fn load_session_transcript_with_segments(
    session: &SessionItem,
    default_model: &str,
    segment: Option<&SessionSegmentEntry>,
) -> SessionTranscript {
    load_session_transcript_with_segments_in_dir(
        antigravity_cli_dir().as_deref(),
        session,
        default_model,
        segment,
    )
}

pub(crate) fn load_session_transcript_with_segments_in_dir(
    base_dir: Option<&Path>,
    session: &SessionItem,
    default_model: &str,
    segment: Option<&SessionSegmentEntry>,
) -> SessionTranscript {
    let Some(seg) = segment else {
        return load_session_transcript_in_dir(base_dir, session, default_model);
    };
    let mut combined_messages = Vec::new();
    let mut detected_model = default_model.to_string();
    let mut last_stamp = None;
    let total_priors = seg.prior_backend_ids.len();
    for (idx, prior_id) in seg.prior_backend_ids.iter().enumerate() {
        let has_file = base_dir
            .map(|d| transcript_path_in_dir(d, prior_id).exists())
            .unwrap_or(false);
        if has_file {
            let mut seg_sess = session.clone();
            seg_sess.id = prior_id.clone();
            let tr = load_session_transcript_in_dir(base_dir, &seg_sess, &detected_model);
            detected_model = tr.model_name;
            if tr.stamp.is_some() {
                last_stamp = tr.stamp;
            }
            combined_messages.extend(tr.messages);
        }
        let divider_ts = if idx + 1 == total_priors {
            seg.cleared_at.clone().unwrap_or_default()
        } else {
            String::new()
        };
        combined_messages.push(ChatMessage {
            role: MessageRole::System,
            timestamp: divider_ts,
            thinking: None,
            content: CLEAR_MEMORY_DIVIDER_TEXT.to_string(),
        });
    }
    if let Some(active_id) = seg.active_backend_id.as_deref() {
        let mut active_sess = session.clone();
        active_sess.id = active_id.to_string();
        let active_tr = load_session_transcript_in_dir(base_dir, &active_sess, &detected_model);
        let active_has_file = base_dir
            .map(|d| transcript_path_in_dir(d, active_id).exists())
            .unwrap_or(false);
        if active_has_file {
            combined_messages.extend(active_tr.messages);
        }
        return SessionTranscript {
            messages: combined_messages,
            model_name: active_tr.model_name,
            context_tokens: active_tr.context_tokens,
            token_speed_tps: active_tr.token_speed_tps,
            is_turn_pending: active_tr.is_turn_pending,
            stamp: active_tr.stamp.or(last_stamp),
        };
    }
    SessionTranscript {
        messages: combined_messages,
        model_name: detected_model,
        context_tokens: 0,
        token_speed_tps: None,
        is_turn_pending: false,
        stamp: last_stamp,
    }
}

fn empty_transcript(
    session: &SessionItem,
    model_name: String,
    stamp: Option<TranscriptStamp>,
) -> SessionTranscript {
    SessionTranscript {
        messages: fallback_messages_for_session(session),
        model_name,
        context_tokens: 0,
        token_speed_tps: None,
        is_turn_pending: false,
        stamp,
    }
}

pub(crate) fn load_session_transcript_in_dir(
    base_dir: Option<&Path>,
    session: &SessionItem,
    default_model: &str,
) -> SessionTranscript {
    let mut detected_model = default_model.to_string();
    let Some(path) = base_dir
        .map(|dir| transcript_path_in_dir(dir, &session.id))
        .filter(|p| p.exists())
    else {
        return empty_transcript(session, detected_model, None);
    };
    let stamp = path_stamp(&path);
    let mut context_tokens = 0u64;
    let mut messages = Vec::new();
    let mut truncated_targets: Vec<(usize, usize, bool)> = Vec::new();
    let mut turn = PendingAssistantTurn::new(false);
    let (mut is_compact, mut ckpt_done) = (false, false);
    let (mut gen_tok, mut gen_secs) = (0u64, 0i64);
    let mut last_tps: Option<f64> = None;
    let mut pending_gen: Option<(i64, u64)> = None;

    let acc_gen =
        |pending: Option<(i64, u64)>, end_ep: Option<i64>, tok: &mut u64, secs: &mut i64| {
            if let (Some((s, o)), Some(e)) = (pending, end_ep)
                && o > 0
                && e >= s
                && (e - s) <= 600
            {
                *tok = tok.saturating_add(o);
                *secs = secs.saturating_add((e - s).max(1));
            }
        };

    if for_each_transcript_step(&path, 0, |line_idx, step| {
        let step_ep = parse_iso8601_to_epoch(step.created_at.trim());
        acc_gen(pending_gen.take(), step_ep, &mut gen_tok, &mut gen_secs);
        let trunc = step.content_truncated();
        let ts = format_iso_local_datetime(&step.created_at);

        if step.is_user() {
            if let Some(m) = extract_model_selection(&step.content) {
                detected_model = m;
            }
            let user_text = extract_user_request(&step.content);
            if !user_text.is_empty() {
                if gen_tok > 0 && gen_secs > 0 {
                    last_tps = Some(gen_tok as f64 / gen_secs as f64);
                }
                (gen_tok, gen_secs) = (0, 0);
                turn.flush_into(&mut messages, &mut truncated_targets, false);
                is_compact = is_compact_slash_prompt(&user_text);
                ckpt_done = false;
                let msg_idx = messages.len();
                messages.push(ChatMessage {
                    role: MessageRole::User,
                    timestamp: ts,
                    thinking: None,
                    content: user_text,
                });
                if trunc {
                    truncated_targets.push((line_idx, msg_idx, true));
                }
                turn = PendingAssistantTurn::new(true);
            }
        } else if step.is_checkpoint() && step.is_done() {
            if step.output_tokens > 0 {
                context_tokens = step.output_tokens;
            }
            if is_compact {
                ckpt_done = true;
                turn.completed = true;
                if turn.final_answer.is_none() {
                    turn.final_answer = Some((
                        line_idx,
                        COMPACT_CHECKPOINT_DONE_REPLY.to_string(),
                        false,
                        ts,
                    ));
                }
            }
        } else if step.is_planner() {
            if let Some(disp) = resolve_model_slug_to_display(&step.model) {
                detected_model = disp;
            }
            let total_in = step.input_tokens.saturating_add(step.cache_read_tokens);
            if total_in > 0 {
                context_tokens = total_in;
            }
            if step.output_tokens > 0 {
                pending_gen = step_ep.map(|ep| (ep, step.output_tokens));
            }
            if !step.thinking.trim().is_empty() {
                turn.thinking_parts.push(step.thinking.trim().to_string());
            }
            let content = step.content.trim().to_string();
            let has_body = !content.is_empty() || trunc;
            if step.tool_calls.is_empty() {
                if has_body {
                    turn.final_answer = Some((line_idx, content, trunc, ts));
                    turn.completed = true;
                }
            } else {
                if !ckpt_done {
                    turn.completed = false;
                }
                if has_body {
                    turn.fallback_partial = Some((line_idx, content, trunc, ts));
                }
            }
        }
    })
    .is_none()
    {
        return empty_transcript(session, detected_model, stamp);
    }

    let is_turn_pending = turn.flush_into(&mut messages, &mut truncated_targets, true);
    if !truncated_targets.is_empty()
        && let Ok(full_file) = File::open(path.with_file_name("transcript_full.jsonl"))
    {
        let mut pos = 0;
        for (idx, line) in BufReader::new(full_file)
            .lines()
            .map_while(Result::ok)
            .enumerate()
        {
            let Some(&(want_line, msg_idx, is_user)) = truncated_targets.get(pos) else {
                break;
            };
            if idx == want_line {
                if let Ok(fs) = serde_json::from_str::<TranscriptStep>(&line) {
                    if is_user {
                        if let Some(m) = extract_model_selection(&fs.content) {
                            detected_model = m;
                        }
                        let req = extract_user_request(&fs.content);
                        if !req.is_empty() {
                            messages[msg_idx].content = req;
                        }
                    } else if !fs.content.trim().is_empty() {
                        messages[msg_idx].content = fs.content.trim().to_string();
                    }
                }
                pos += 1;
            }
        }
    }

    let mtime_ep = stamp.and_then(|(_, m)| {
        m.duration_since(UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs() as i64)
    });
    acc_gen(pending_gen.take(), mtime_ep, &mut gen_tok, &mut gen_secs);
    let token_speed_tps = if gen_tok > 0 && gen_secs > 0 {
        Some(gen_tok as f64 / gen_secs as f64)
    } else {
        last_tps
    };
    if messages.is_empty() && !is_turn_pending {
        messages = fallback_messages_for_session(session);
    }
    SessionTranscript {
        messages,
        model_name: detected_model,
        context_tokens,
        token_speed_tps,
        is_turn_pending,
        stamp,
    }
}

#[derive(Clone, Default)]
struct CachedTranscriptTokens {
    totals: TokenBucketTotals,
    by_ymd: BTreeMap<String, TokenBucketTotals>,
    by_model: HashMap<String, TokenBucketTotals>,
    by_ymd_model: HashMap<String, HashMap<String, TokenBucketTotals>>,
    last_ymd: String,
}

type TokenCacheMap = HashMap<PathBuf, (TranscriptStamp, CachedTranscriptTokens)>;
static SESSION_TOKEN_CACHE: OnceLock<Mutex<TokenCacheMap>> = OnceLock::new();

fn add_bucket(
    map: &mut HashMap<String, TokenBucketTotals>,
    key: String,
    delta: &TokenBucketTotals,
) {
    map.entry(key).or_default().add_assign(delta);
}

fn load_cached_transcript_tokens(path: &Path) -> Option<CachedTranscriptTokens> {
    let stamp = path_stamp(path)?;
    let cache = SESSION_TOKEN_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(g) = cache.lock()
        && let Some((st, c)) = g.get(path)
        && *st == stamp
    {
        return Some(c.clone());
    }
    let mut cached = CachedTranscriptTokens::default();
    let mut active_model = String::new();
    for_each_transcript_step(path, 0, |_, step| {
        if !step.content.is_empty()
            && let Some(m) = extract_model_selection(&step.content)
        {
            active_model = m;
        }
        if step.input_tokens == 0 && step.cache_read_tokens == 0 && step.output_tokens == 0 {
            return;
        }
        let step_model = if !step.model.trim().is_empty() {
            step.model.trim()
        } else {
            active_model.as_str()
        };
        let norm_model = normalize_model_stat_name(step_model);
        let step_tot = TokenBucketTotals {
            input_tokens: step.input_tokens,
            cache_read_tokens: step.cache_read_tokens,
            output_tokens: step.output_tokens,
            step_count: 1,
            cost_nanodollars: estimate_step_cost_nanodollars(
                step_model,
                step.input_tokens,
                step.cache_read_tokens,
                step.output_tokens,
            ),
        };
        cached.totals.add_assign(&step_tot);
        add_bucket(&mut cached.by_model, norm_model.clone(), &step_tot);
        let dt = format_iso_local_datetime(&step.created_at);
        if dt.len() >= 10 && dt.as_bytes()[4] == b'-' && dt.as_bytes()[7] == b'-' {
            let ymd = dt[..10].to_string();
            cached
                .by_ymd
                .entry(ymd.clone())
                .or_default()
                .add_assign(&step_tot);
            add_bucket(
                cached.by_ymd_model.entry(ymd.clone()).or_default(),
                norm_model,
                &step_tot,
            );
            if ymd > cached.last_ymd {
                cached.last_ymd = ymd;
            }
        }
    })?;
    if let Ok(mut g) = cache.lock() {
        g.insert(path.to_path_buf(), (stamp, cached.clone()));
    }
    Some(cached)
}

#[derive(Clone, Default)]
struct CachedTokenLedgerState {
    brain_dir_stamp: Option<TranscriptStamp>,
    db_stamp: Option<TranscriptStamp>,
    brain_ids: BTreeSet<String>,
    parent_map: HashMap<String, String>,
    hidden_companion_ids: HashSet<String>,
    last_key: Option<(Vec<String>, Option<String>, String, String)>,
    transcript_stamps: HashMap<String, Option<TranscriptStamp>>,
    summary: TokenUsageSummary,
}

fn token_ledger_cache() -> &'static Mutex<HashMap<PathBuf, CachedTokenLedgerState>> {
    static LEDGER: OnceLock<Mutex<HashMap<PathBuf, CachedTokenLedgerState>>> = OnceLock::new();
    LEDGER.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn collect_token_usage_summary_in_dir(
    cli_dir: &Path,
    sessions: &[SessionItem],
    active_session_id: Option<&str>,
    today_ymd: &str,
    cutoff_7d_ymd: &str,
) -> TokenUsageSummary {
    let brain_dir = cli_dir.join("brain");
    let db_path = cli_dir.join("conversation_summaries.db");
    let brain_dir_stamp = path_stamp(&brain_dir);
    let db_stamp = path_stamp(&db_path);
    let mut session_ids: Vec<String> = sessions.iter().map(|s| s.id.clone()).collect();
    session_ids.sort();
    session_ids.dedup();
    let req_key = (
        session_ids.clone(),
        active_session_id.map(str::to_string),
        today_ymd.to_string(),
        cutoff_7d_ymd.to_string(),
    );

    let mut prev = token_ledger_cache()
        .lock()
        .ok()
        .and_then(|g| g.get(cli_dir).cloned())
        .unwrap_or_default();

    let brain_unchanged = prev.brain_dir_stamp == brain_dir_stamp && brain_dir_stamp.is_some();
    if !brain_unchanged {
        prev.brain_ids = fs::read_dir(&brain_dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| {
                e.file_name()
                    .to_str()
                    .filter(|s| !s.starts_with('.'))
                    .map(str::to_owned)
            })
            .collect();
        prev.brain_dir_stamp = brain_dir_stamp;
    }

    let mut seen_ids = prev.brain_ids.clone();
    seen_ids.extend(session_ids);

    let db_unchanged = prev.db_stamp == db_stamp;
    if !db_unchanged {
        prev.parent_map.clear();
        prev.hidden_companion_ids.clear();
        let _ = with_cached_readonly_sqlite(&db_path, |conn| {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT conversation_id, COALESCE(parent_conversation_id, '') FROM conversation_summaries WHERE parent_conversation_id IS NOT NULL AND parent_conversation_id != ''",
            ) && let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            {
                for (cid, p) in rows.flatten().filter(|(c, p)| !c.is_empty() && !p.is_empty()) {
                    prev.parent_map.insert(cid, p);
                }
            }
            let (dyn_agent, _) = resolve_companion_agent_identity();
            if let Ok(mut stmt) = conn.prepare(
                "SELECT conversation_id FROM conversation_summaries WHERE agent_name = ?1 OR agent_name = ?2 OR workspace_uris LIKE '%ratatui-anticli-companion%'",
            ) && let Ok(rows) = stmt.query_map(params![COMPANION_AGENT_NAME, dyn_agent], |r| r.get::<_, String>(0))
            {
                prev.hidden_companion_ids.extend(rows.flatten().filter(|c| !c.is_empty()));
            }
        });
        prev.db_stamp = db_stamp;
    }

    let mut changed = !brain_unchanged
        || !db_unchanged
        || prev.last_key.as_ref() != Some(&req_key)
        || prev.transcript_stamps.len() != seen_ids.len();
    let mut fresh_stamps = HashMap::with_capacity(seen_ids.len());
    for sid in &seen_ids {
        let st = (!prev.hidden_companion_ids.contains(sid))
            .then(|| path_stamp(&transcript_path_in_dir(cli_dir, sid)))
            .flatten();
        if !changed && prev.transcript_stamps.get(sid) != Some(&st) {
            changed = true;
        }
        fresh_stamps.insert(sid.clone(), st);
    }
    if !changed {
        return prev.summary;
    }

    let mut summary = TokenUsageSummary::default();
    let (mut per_sess, mut today_sess, mut all_m, mut today_m, mut cur_m) = (
        HashMap::<String, (TokenBucketTotals, String)>::new(),
        HashMap::<String, TokenBucketTotals>::new(),
        HashMap::<String, TokenBucketTotals>::new(),
        HashMap::<String, TokenBucketTotals>::new(),
        HashMap::<String, TokenBucketTotals>::new(),
    );

    let segment_secondary_to_logical = crate::runtime::json_store::SESSION_SEGMENTS_STORE
        .read_from_path(&crate::runtime::json_store::SESSION_SEGMENTS_STORE.path_in_dir(cli_dir))
        .secondary_backend_to_logical();
    for sid in &seen_ids {
        if prev.hidden_companion_ids.contains(sid) {
            continue;
        }
        let Some(c) = load_cached_transcript_tokens(&transcript_path_in_dir(cli_dir, sid)) else {
            continue;
        };
        if c.totals.total() == 0 {
            continue;
        }
        summary.all_time.add_assign(&c.totals);
        for (m, b) in &c.by_model {
            add_bucket(&mut all_m, m.clone(), b);
        }
        let mut owner = sid.clone();
        for _ in 0..8 {
            match prev
                .parent_map
                .get(&owner)
                .or_else(|| segment_secondary_to_logical.get(&owner))
            {
                Some(p) if !p.is_empty() && p != &owner => owner = p.clone(),
                _ => break,
            }
        }
        for (ymd, b) in &c.by_ymd {
            *summary.daily_totals.entry(ymd.clone()).or_insert(0) += b.total();
            if ymd == today_ymd {
                summary.today.add_assign(b);
                add_bucket(&mut today_sess, owner.clone(), b);
            }
            if !cutoff_7d_ymd.is_empty() && ymd.as_str() >= cutoff_7d_ymd {
                summary.last_7d.add_assign(b);
            }
        }
        if let Some(tm) = c.by_ymd_model.get(today_ymd) {
            for (m, b) in tm {
                add_bucket(&mut today_m, m.clone(), b);
            }
        }
        if active_session_id == Some(owner.as_str()) {
            summary.current_session.add_assign(&c.totals);
            for (m, b) in &c.by_model {
                add_bucket(&mut cur_m, m.clone(), b);
            }
        }
        let entry = per_sess.entry(owner).or_default();
        entry.0.add_assign(&c.totals);
        if c.last_ymd > entry.1 {
            entry.1 = c.last_ymd;
        }
    }

    let sort_models = |map: HashMap<String, TokenBucketTotals>| {
        let mut out: Vec<_> = map
            .into_iter()
            .filter(|(_, t)| t.total() > 0)
            .map(|(model, totals)| ModelTokenSummary { model, totals })
            .collect();
        out.sort_by(|a, b| {
            b.totals
                .total()
                .cmp(&a.totals.total())
                .then_with(|| a.model.cmp(&b.model))
        });
        out
    };
    (
        summary.all_time_by_model,
        summary.today_by_model,
        summary.current_session_by_model,
    ) = (sort_models(all_m), sort_models(today_m), sort_models(cur_m));

    let sort_sessions = |mut list: Vec<SessionTokenSummary>| {
        list.retain(|s| s.totals.total() > 0);
        list.sort_by(|a, b| {
            b.totals
                .total()
                .cmp(&a.totals.total())
                .then_with(|| b.last_active_ymd.cmp(&a.last_active_ymd))
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        list
    };
    summary.today_per_session = sort_sessions(
        today_sess
            .into_iter()
            .map(|(session_id, totals)| SessionTokenSummary {
                session_id,
                totals,
                last_active_ymd: today_ymd.into(),
            })
            .collect(),
    );
    summary.per_session = sort_sessions(
        per_sess
            .into_iter()
            .map(
                |(session_id, (totals, last_active_ymd))| SessionTokenSummary {
                    session_id,
                    totals,
                    last_active_ymd,
                },
            )
            .collect(),
    );
    summary.session_count = summary.per_session.len();

    prev.last_key = Some(req_key);
    prev.transcript_stamps = fresh_stamps;
    prev.summary = summary.clone();
    if let Ok(mut g) = token_ledger_cache().lock() {
        g.insert(cli_dir.to_path_buf(), prev);
    }
    summary
}

pub fn collect_token_usage_summary(
    sessions: &[SessionItem],
    active_session_id: Option<&str>,
) -> TokenUsageSummary {
    let Some(cli_dir) = antigravity_cli_dir() else {
        return TokenUsageSummary::default();
    };
    collect_token_usage_summary_in_dir(
        &cli_dir,
        sessions,
        active_session_id,
        &today_local_ymd_str(),
        &local_ymd_days_ago(6),
    )
}

fn truncate_chars_with_ellipsis(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let keep: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{keep}…")
}

pub(crate) fn clean_step_text_field(raw: &str) -> String {
    raw.replace("**", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn unquote_tool_arg(val: Option<&Value>) -> String {
    let raw = match val {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => return n.to_string(),
        Some(Value::Bool(b)) => return b.to_string(),
        _ => return String::new(),
    };
    serde_json::from_str::<String>(&raw)
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| raw.trim_matches('"').trim().to_string())
}

fn arg_str(args: Option<&Value>, key: &str) -> String {
    unquote_tool_arg(args.and_then(|a| a.get(key)))
}

fn basename_display(path_str: &str) -> String {
    Path::new(path_str)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(path_str)
        .to_string()
}

fn short_path_display(path_str: &str) -> String {
    let t = path_str.trim();
    if t.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = Path::new(t)
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    if parts.len() >= 2 {
        format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        basename_display(t)
    }
}

fn parse_update_steps_arg(args: Option<&Value>) -> Option<Vec<LiveChecklistItem>> {
    let parsed_val;
    let arr = match args.and_then(|a| a.get("steps"))? {
        Value::Array(items) => items,
        Value::String(raw) => {
            let trimmed = raw.trim();
            let unq =
                serde_json::from_str::<String>(trimmed).unwrap_or_else(|_| trimmed.to_string());
            parsed_val = serde_json::from_str::<Value>(&unq).ok()?;
            parsed_val.as_array()?
        }
        _ => return None,
    };
    let out: Vec<_> = arr
        .iter()
        .filter_map(|item| {
            let title = clean_step_text_field(item.get("title")?.as_str()?);
            if title.is_empty() {
                return None;
            }
            let st = item
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let state = match st.as_str() {
                "done" | "completed" => LiveStepState::Done,
                "in_progress" | "running" | "active" => LiveStepState::Running,
                "failed" | "error" => LiveStepState::Failed,
                "skipped" => LiveStepState::Skipped,
                _ => LiveStepState::Pending,
            };
            Some(LiveChecklistItem { title, state })
        })
        .collect();
    (!out.is_empty()).then_some(out)
}

#[rustfmt::skip]
fn describe_tool_call_cli(tc: &Value) -> Option<(String, String)> {
    let name = tc.get("name").and_then(Value::as_str).unwrap_or("").trim();
    if name.is_empty() { return None; }
    let args = tc.get("args");
    let path_str = unquote_tool_arg(args.and_then(|a| a.get("Path").or_else(|| a.get("AbsolutePath"))));
    let file_or = |fb: &str| {
        let p = if !path_str.is_empty() { path_str.clone() } else { arg_str(args, "TargetFile") };
        if p.is_empty() { fb.into() } else { short_path_display(&p) }
    };
    let query_at = |q: String, p: String| match (q.is_empty(), p.is_empty()) {
        (false, false) => format!("{} @ {}", truncate_chars_with_ellipsis(&q, 20), basename_display(&p)),
        (false, true) => truncate_chars_with_ellipsis(&q, 32),
        _ => short_path_display(&p),
    };
    let (lbl, detail) = match name {
        "read_file" | "view_file" => {
            let p = if path_str.is_empty() { "文件".into() } else { short_path_display(&path_str) };
            let (s, e) = (arg_str(args, "StartLine"), arg_str(args, "EndLine"));
            let d = match (s.is_empty(), e.is_empty()) {
                (false, false) => format!("{p} (L{s}-L{e})"),
                (false, true) => format!("{p} (L{s}+)"),
                _ => p,
            };
            ("Read", d)
        }
        "edit_file" | "replace_file_content" | "multi_replace_file_content" => ("Edit", file_or("代码文件")),
        "write_file" | "write_to_file" => ("Write", file_or("新文件")),
        "run_command" => {
            let s = arg_str(args, "toolSummary");
            let c = if !s.is_empty() { s } else { arg_str(args, "CommandLine") };
            ("Bash", if c.is_empty() { "终端命令".into() } else { truncate_chars_with_ellipsis(&c, 36) })
        }
        "grep_search" => ("Grep", query_at(arg_str(args, "Query"), arg_str(args, "SearchPath"))),
        "find_by_name" => ("Find", query_at(arg_str(args, "Pattern"), arg_str(args, "SearchDirectory"))),
        "list_dir" => {
            let d = arg_str(args, "DirectoryPath");
            ("List", if d.is_empty() { "目录".into() } else { short_path_display(&d) })
        }
        "search_web" => ("Web", truncate_chars_with_ellipsis(&arg_str(args, "query"), 32)),
        "invoke_subagent" => {
            let (r, k) = (arg_str(args, "Role"), arg_str(args, "TypeName"));
            let d = match (r.is_empty(), k.is_empty()) {
                (false, false) => format!("{r} ({k})"), (false, true) => r, (true, false) => k, _ => "子智能体".into(),
            };
            ("Agent", truncate_chars_with_ellipsis(&d, 34))
        }
        "manage_task" => ("Task", arg_str(args, "Action")),
        "manage_subagents" => ("Agent", format!("manage:{}", arg_str(args, "Action"))),
        "send_message" => {
            let r = arg_str(args, "Recipient");
            ("Agent", if r.is_empty() { "发送协同消息".into() } else { format!("msg -> {}", truncate_chars_with_ellipsis(&r, 20)) })
        }
        "exit_plan_mode" => ("Plan", "完成规划，切换执行阶段".into()),
        "enter_plan_mode" => ("Plan", "进入方案评审模式".into()),
        "ask_question" => {
            let q = args.and_then(|a| a.get("questions")).and_then(|q| match q {
                Value::Array(arr) => arr.first().cloned(),
                Value::String(s) => serde_json::from_str::<Vec<Value>>(s).ok().and_then(|v| v.into_iter().next()),
                _ => None,
            }).and_then(|i| i.get("question").and_then(Value::as_str).map(str::to_owned)).unwrap_or_else(|| "等待用户选择".into());
            ("Ask", truncate_chars_with_ellipsis(&q, 34))
        }
        "call_mcp_tool" => {
            let (s, t) = (arg_str(args, "ServerName"), arg_str(args, "ToolName"));
            let d = match (s.is_empty(), t.is_empty()) { (false, false) => format!("{s}/{t}"), (true, false) => t, _ => "MCP 工具".into() };
            ("MCP", truncate_chars_with_ellipsis(&d, 34))
        }
        _ => {
            let fb = args.and_then(Value::as_object).and_then(|m| m.values().map(|v| unquote_tool_arg(Some(v))).find(|s| !s.is_empty())).unwrap_or_default();
            (name, truncate_chars_with_ellipsis(&fb, 32))
        }
    };
    Some((lbl.into(), detail))
}

#[rustfmt::skip]
pub(crate) fn summarize_tool_result_step(status: &str, content: &str) -> (LiveStepState, Option<String>) {
    let st = status.trim().to_ascii_uppercase();
    let bg = content.contains("Tool is running as a background task");
    if bg || matches!(st.as_str(), "RUNNING" | "PENDING" | "ACTIVE") {
        return (LiveStepState::Running, bg.then(|| "后台运行中".into()));
    }
    if content.contains(RATATUI_ASK_ANSWER_PREFIX) {
        return (LiveStepState::Done, Some(if content.contains("cancelled") { "已跳过" } else { "已提交选择" }.into()));
    }
    if matches!(st.as_str(), "ERROR" | "FAILED" | "CANCELLED") {
        return (LiveStepState::Failed, Some("失败".into()));
    }
    if let Some(pos) = content.find("Command exited with code ") {
        let code: String = content[pos + 25..].chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
        if let Ok(n) = code.parse::<i32>() {
            return if n != 0 { (LiveStepState::Failed, Some(format!("exit {n}"))) } else { (LiveStepState::Done, Some("exit 0".into())) };
        }
    }
    if content.contains("Made ") && content.contains(" replacement") {
        return (LiveStepState::Done, Some("已替换".into()));
    }
    if content.starts_with("Error:") || content.contains("\nError:") {
        return (LiveStepState::Failed, Some("错误".into()));
    }
    (LiveStepState::Done, None)
}

#[derive(Clone, Default)]
pub(crate) struct TranscriptTailCursor {
    file_id: (u64, u64),
    byte_offset: u64,
    line_count: usize,
    checklist: Vec<LiveChecklistItem>,
    tool_steps: Vec<LiveToolStep>,
    pending_tool_indices: VecDeque<Option<usize>>,
    latest_thinking: String,
    latest_commentary: String,
}

impl TranscriptTailCursor {
    fn reset(&mut self, file_id: (u64, u64)) {
        *self = Self {
            file_id,
            ..Self::default()
        };
    }

    fn ingest_step(&mut self, step: &TranscriptStep) {
        if step.is_user() {
            self.checklist.clear();
            self.tool_steps.clear();
            self.pending_tool_indices.clear();
            self.latest_thinking.clear();
            self.latest_commentary.clear();
        } else if step.is_checkpoint() {
            self.tool_steps.push(LiveToolStep {
                tool_label: "Checkpoint".to_string(),
                detail: "上下文压缩检查点".to_string(),
                state: LiveStepState::Done,
                result_note: None,
            });
        } else if step.is_planner() {
            if !step.thinking.trim().is_empty() {
                self.latest_thinking =
                    clean_step_text_field(&truncate_chars_with_ellipsis(step.thinking.trim(), 160));
            }
            if !step.content.trim().is_empty()
                && !step.tool_calls.is_empty()
                && let Some(l) = step
                    .content
                    .trim()
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
            {
                self.latest_commentary =
                    clean_step_text_field(&truncate_chars_with_ellipsis(l, 140));
            }
            for tc in &step.tool_calls {
                if tc.get("name").and_then(Value::as_str).map(str::trim) == Some("update_steps") {
                    if let Some(items) = parse_update_steps_arg(tc.get("args")) {
                        self.checklist = items;
                    }
                    self.pending_tool_indices.push_back(None);
                } else if let Some((tool_label, detail)) = describe_tool_call_cli(tc) {
                    let idx = self.tool_steps.len();
                    self.tool_steps.push(LiveToolStep {
                        tool_label,
                        detail,
                        state: LiveStepState::Running,
                        result_note: None,
                    });
                    self.pending_tool_indices.push_back(Some(idx));
                }
            }
        } else if step.source == "MODEL" && step.step_type == "GENERIC" {
            let (st, note) = summarize_tool_result_step(&step.status, &step.content);
            if let Some(Some(idx)) = self.pending_tool_indices.pop_front()
                && let Some(target) = self.tool_steps.get_mut(idx)
            {
                target.state = st;
                target.result_note = note;
            }
        }
    }
}

pub(crate) fn transcript_tail_cache() -> &'static Mutex<HashMap<PathBuf, TranscriptTailCursor>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, TranscriptTailCursor>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn file_dev_ino(meta: &fs::Metadata) -> (u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        (0, 0)
    }
}

struct CachedReadOnlyDb {
    path: PathBuf,
    file_id: (u64, u64),
    conn: Connection,
}

pub(crate) fn with_cached_readonly_sqlite<R>(
    db_path: &Path,
    f: impl FnOnce(&Connection) -> R,
) -> Option<R> {
    static DB_CACHE: OnceLock<Mutex<Option<CachedReadOnlyDb>>> = OnceLock::new();
    let meta = fs::metadata(db_path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let fid = file_dev_ino(&meta);
    let mut guard = DB_CACHE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !matches!(guard.as_ref(), Some(c) if c.path == db_path && c.file_id == fid) {
        let conn = Connection::open_with_flags(
            db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .ok()?;
        *guard = Some(CachedReadOnlyDb {
            path: db_path.to_path_buf(),
            file_id: fid,
            conn,
        });
    }
    guard.as_ref().map(|c| f(&c.conn))
}

pub(crate) fn extract_live_turn_activity_in_dir(
    cli_dir: &Path,
    session_id: &str,
    _user_prompt: &str,
    _exec_mode: ExecutionMode,
    elapsed_secs: u64,
) -> LiveTurnActivity {
    let tpath = transcript_path_in_dir(cli_dir, session_id);
    let cursor = if let Ok(meta) = fs::metadata(&tpath) {
        let (file_len, fid) = (meta.len(), file_dev_ino(&meta));
        let mut guard = transcript_tail_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(tpath.clone()).or_default();
        if entry.file_id != fid || file_len < entry.byte_offset {
            entry.reset(fid);
        }
        if file_len > entry.byte_offset
            && let Ok(mut file) = File::open(&tpath)
            && file.seek(SeekFrom::Start(entry.byte_offset)).is_ok()
        {
            let mut reader = BufReader::new(file);
            let mut line_buf = String::new();
            loop {
                line_buf.clear();
                let Ok(n) = reader.read_line(&mut line_buf) else {
                    break;
                };
                if n == 0 {
                    break;
                }
                let ends_nl = line_buf.ends_with('\n');
                let trimmed = line_buf.trim();
                if trimmed.is_empty() {
                    if ends_nl {
                        entry.byte_offset += n as u64;
                    }
                    continue;
                }
                match serde_json::from_str::<TranscriptStep>(trimmed) {
                    Ok(step) => {
                        entry.byte_offset += n as u64;
                        entry.line_count += 1;
                        entry.ingest_step(&step);
                    }
                    Err(_) if ends_nl => {
                        entry.byte_offset += n as u64;
                        entry.line_count += 1;
                    }
                    Err(_) => break,
                }
            }
        }
        entry.clone()
    } else {
        if let Ok(mut g) = transcript_tail_cache().lock() {
            g.remove(&tpath);
        }
        TranscriptTailCursor::default()
    };

    let total_tool_count = cursor.tool_steps.len();
    let mut tool_steps = cursor.tool_steps;
    if tool_steps.len() > 8 {
        tool_steps.drain(..tool_steps.len() - 8);
    }

    let mut subagent_steps = 0u64;
    let mut subagent_notes = Vec::new();
    if !session_id.is_empty() {
        let _ = with_cached_readonly_sqlite(&cli_dir.join("conversation_summaries.db"), |conn| {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT COALESCE(agent_name, ''), COALESCE(step_count, 0) FROM conversation_summaries WHERE parent_conversation_id = ?1 ORDER BY last_modified_time DESC",
            ) && let Ok(rows) = stmt.query_map(params![session_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            {
                for (name, steps) in rows.flatten() {
                    let sc = steps.max(0) as u64;
                    subagent_steps = subagent_steps.saturating_add(sc);
                    if subagent_notes.len() < 3 && sc > 0 {
                        let lbl = if name.trim().is_empty() { "子智能体" } else { name.trim() };
                        subagent_notes.push(format!("{lbl}({sc}步)"));
                    }
                }
            }
        });
    }

    let local_progress = if let Some(last) = tool_steps.last() {
        let mut msg = if last.detail.is_empty() {
            last.tool_label.clone()
        } else {
            format!("{} {}", last.tool_label, last.detail)
        };
        if subagent_steps > 0 {
            msg.push_str(&format!("（子智能体已推进 {subagent_steps} 步）"));
        }
        msg
    } else if !cursor.latest_thinking.is_empty() {
        format!(
            "已进入深度思考：{}",
            truncate_chars_with_ellipsis(&cursor.latest_thinking, 36)
        )
    } else {
        format!("已接收请求，正在组织推演思路（已等待 {elapsed_secs}s）…")
    };

    LiveTurnActivity {
        signature: (cursor.line_count, subagent_steps),
        local_progress,
        latest_thinking: cursor.latest_thinking,
        latest_commentary: cursor.latest_commentary,
        checklist: cursor.checklist,
        tool_steps,
        subagent_notes,
        total_tool_count,
    }
}

pub fn extract_live_turn_activity(
    session_id: &str,
    user_prompt: &str,
    exec_mode: ExecutionMode,
    elapsed_secs: u64,
) -> LiveTurnActivity {
    antigravity_cli_dir()
        .map(|d| {
            extract_live_turn_activity_in_dir(&d, session_id, user_prompt, exec_mode, elapsed_secs)
        })
        .unwrap_or_default()
}
