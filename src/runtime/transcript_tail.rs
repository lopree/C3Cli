use crate::app::{ChatMessage, MessageRole};
use crate::domain::{
    ExecutionMode, LiveChecklistItem, LiveStepState, LiveToolStep, LiveTurnActivity,
    ModelTokenSummary, QuotaBucket, QuotaInfo, SessionItem, SessionTokenSummary, SessionTranscript,
    TokenBucketTotals, TokenUsageSummary, TranscriptStamp, estimate_step_cost_nanodollars,
    extract_model_selection, extract_user_request, fallback_messages_for_session,
    format_iso_local_datetime, local_ymd_days_ago, normalize_model_stat_name,
    parse_iso8601_to_epoch, today_local_ymd_str,
};
use crate::runtime::agy_pool::{
    COMPACT_CHECKPOINT_DONE_REPLY, COMPANION_AGENT_NAME, is_compact_slash_prompt,
    resolve_agy_binary, resolve_model_slug_to_display, spawn_with_etxtbsy_retry,
};
use crate::runtime::antigravity_cli_dir;
use crate::runtime::ask_bridge::RATATUI_ASK_ANSWER_PREFIX;
use crate::runtime::json_store::save_json_atomic;
use crate::runtime::workspace_scan::resolve_companion_agent_identity;
use rusqlite::{Connection, OpenFlags, params};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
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

pub fn check_statusline_stamp() -> Option<TranscriptStamp> {
    let cache = quota_cache_path();
    check_statusline_stamp_from_paths(Path::new(STATUSLINE_JSON_PATH), cache.as_deref())
}

pub(crate) fn check_statusline_stamp_from_paths(
    statusline_path: &Path,
    cache_path: Option<&Path>,
) -> Option<TranscriptStamp> {
    let m_tmp = fs::metadata(statusline_path)
        .ok()
        .and_then(|m| m.modified().ok().map(|t| (m.len(), t)));
    let m_cache = cache_path
        .and_then(|p| fs::metadata(p).ok())
        .and_then(|m| m.modified().ok().map(|t| (m.len(), t)));
    match (m_tmp, m_cache) {
        (Some((l1, t1)), Some((l2, t2))) => {
            Some((l1.wrapping_mul(1_000_003).wrapping_add(l2), t1.max(t2)))
        }
        (Some(s), None) | (None, Some(s)) => Some(s),
        (None, None) => None,
    }
}

#[cfg(test)]
pub fn parse_quota_from_json_str(raw: &str) -> QuotaInfo {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return QuotaInfo::default();
    };
    parse_quota_from_value(&val)
}

pub(crate) fn parse_quota_bucket(obj: &serde_json::Map<String, serde_json::Value>) -> QuotaBucket {
    QuotaBucket {
        remaining_fraction: obj.get("remaining_fraction").and_then(|v| v.as_f64()),
        reset_in_seconds: obj.get("reset_in_seconds").and_then(|v| v.as_i64()),
        reset_epoch_secs: obj
            .get("reset_epoch_secs")
            .and_then(|v| v.as_i64())
            .or_else(|| {
                obj.get("reset_time")
                    .and_then(|v| v.as_str())
                    .and_then(parse_iso8601_to_epoch)
            }),
    }
}

pub(crate) fn parse_quota_from_value(val: &serde_json::Value) -> QuotaInfo {
    if let Some(q) = val.get("quota").and_then(|v| v.as_object()) {
        let parse_named_bucket = |keys: &[&str]| -> Option<QuotaBucket> {
            for key in keys {
                if let Some(obj) = q.get(*key).and_then(|v| v.as_object()) {
                    return Some(parse_quota_bucket(obj));
                }
            }
            None
        };
        let info = QuotaInfo {
            gemini_5h: parse_named_bucket(&["gemini-5h", "5h"]),
            gemini_weekly: parse_named_bucket(&["gemini-weekly", "weekly"]),
            third_party_5h: parse_named_bucket(&["3p-5h", "claude-5h"]),
            third_party_weekly: parse_named_bucket(&["3p-weekly", "claude-weekly"]),
        };
        if info.has_any_bucket() {
            return info;
        }
    }

    let mut info = QuotaInfo::default();
    if let Some(groups) = val
        .get("command")
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("groups"))
        .or_else(|| val.get("groups"))
        .and_then(|g| g.as_array())
    {
        for group in groups {
            let group_is_gemini = group
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase()
                .contains("gemini");
            let Some(buckets) = group.get("buckets").and_then(|v| v.as_array()) else {
                continue;
            };
            for bucket_val in buckets {
                let Some(obj) = bucket_val.as_object() else {
                    continue;
                };
                let bucket = parse_quota_bucket(obj);
                let id = obj.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let window = obj.get("window").and_then(|v| v.as_str()).unwrap_or("");
                match (id, window) {
                    ("gemini-5h", _) => info.gemini_5h = Some(bucket),
                    ("gemini-weekly", _) => info.gemini_weekly = Some(bucket),
                    ("3p-5h" | "claude-5h", _) => info.third_party_5h = Some(bucket),
                    ("3p-weekly" | "claude-weekly", _) => info.third_party_weekly = Some(bucket),
                    (_, "5h") if group_is_gemini => info.gemini_5h = Some(bucket),
                    (_, "weekly") if group_is_gemini => info.gemini_weekly = Some(bucket),
                    (_, "5h") => info.third_party_5h = Some(bucket),
                    (_, "weekly") => info.third_party_weekly = Some(bucket),
                    _ => {}
                }
            }
        }
    }
    info
}

pub(crate) fn bucket_to_json(b: &QuotaBucket) -> serde_json::Value {
    serde_json::json!({
        "remaining_fraction": b.remaining_fraction,
        "reset_in_seconds": b.reset_in_seconds,
        "reset_epoch_secs": b.reset_epoch_secs,
    })
}

pub(crate) fn write_quota_cache_atomic(cache_path: &Path, quota: &QuotaInfo) -> io::Result<()> {
    if let Some(parent) = cache_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut quota_map = serde_json::Map::new();
    for (key, bucket_opt) in [
        ("gemini-5h", &quota.gemini_5h),
        ("gemini-weekly", &quota.gemini_weekly),
        ("3p-5h", &quota.third_party_5h),
        ("3p-weekly", &quota.third_party_weekly),
    ] {
        if let Some(bucket) = bucket_opt {
            quota_map.insert(key.to_string(), bucket_to_json(bucket));
        }
    }
    let payload = serde_json::json!({
        "updated_at_epoch": now_secs,
        "quota": serde_json::Value::Object(quota_map),
    });
    save_json_atomic(cache_path, &payload)
}

pub(crate) fn read_quota_file(
    path: &Path,
) -> Option<(Option<SystemTime>, serde_json::Value, QuotaInfo)> {
    let mtime = fs::metadata(path).ok().and_then(|m| m.modified().ok());
    let raw = fs::read_to_string(path).ok()?;
    let val = serde_json::from_str::<serde_json::Value>(&raw).ok()?;
    let quota = parse_quota_from_value(&val);
    Some((mtime, val, quota))
}

pub fn load_statusline_snapshot() -> StatuslineSnapshot {
    let cache = quota_cache_path();
    load_statusline_snapshot_from_paths(Path::new(STATUSLINE_JSON_PATH), cache.as_deref())
}

pub(crate) fn load_statusline_snapshot_from_paths(
    statusline_path: &Path,
    cache_path: Option<&Path>,
) -> StatuslineSnapshot {
    let tmp_entry = read_quota_file(statusline_path);
    let cache_entry = cache_path.and_then(read_quota_file);

    let conversation_id = tmp_entry.as_ref().and_then(|(_, val, _)| {
        val.get("conversation_id")
            .or_else(|| val.get("session_id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    });
    let total_output_tokens = tmp_entry.as_ref().and_then(|(_, val, _)| {
        val.get("context_window")
            .and_then(|cw| cw.get("total_output_tokens"))
            .and_then(|v| v.as_u64())
    });

    let tmp_quota = tmp_entry
        .as_ref()
        .map(|(m, _, q)| (*m, q))
        .filter(|(_, q)| q.has_any_bucket());
    let cache_quota = cache_entry
        .as_ref()
        .map(|(m, _, q)| (*m, q))
        .filter(|(_, q)| q.has_any_bucket());

    let quota = match (tmp_quota, cache_quota) {
        (Some((Some(tm), q_tmp)), Some((Some(cm), q_cache))) => {
            if tm > cm {
                if let Some(cp) = cache_path {
                    let _ = write_quota_cache_atomic(cp, q_tmp);
                }
                q_tmp.clone()
            } else {
                q_cache.clone()
            }
        }
        (Some((_, q_tmp)), Some((_, _))) => q_tmp.clone(),
        (Some((tm, q_tmp)), None) => {
            if let Some(cp) = cache_path {
                let cache_mtime = fs::metadata(cp).ok().and_then(|m| m.modified().ok());
                if cache_mtime.is_none() || matches!((tm, cache_mtime), (Some(t), Some(c)) if t > c)
                {
                    let _ = write_quota_cache_atomic(cp, q_tmp);
                }
            }
            q_tmp.clone()
        }
        (None, Some((_, q_cache))) => q_cache.clone(),
        (None, None) => QuotaInfo::default(),
    };

    let stamp = check_statusline_stamp_from_paths(statusline_path, cache_path);
    StatuslineSnapshot {
        quota,
        conversation_id,
        total_output_tokens,
        stamp,
    }
}

pub fn load_quota_info() -> QuotaInfo {
    load_statusline_snapshot().quota
}

static QUOTA_REFRESH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

struct QuotaRefreshGuard;

impl Drop for QuotaRefreshGuard {
    fn drop(&mut self) {
        QUOTA_REFRESH_IN_FLIGHT.store(false, Ordering::Release);
    }
}

pub fn is_quota_refresh_in_flight() -> bool {
    QUOTA_REFRESH_IN_FLIGHT.load(Ordering::Acquire)
}

/// Fetches live quota buckets headlessly via `agy -p "/usage" --output-format json` and atomically writes `cache_path`.
pub(crate) fn refresh_quota_via_agy_with_paths(
    agy_bin: &Path,
    cache_path: &Path,
    timeout: Duration,
) -> Result<QuotaInfo, String> {
    let mut cmd = Command::new(agy_bin);
    cmd.args(["-p", "/usage", "--output-format", "json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if Path::new("/tmp").is_dir() {
        cmd.current_dir("/tmp");
    }

    let mut child = spawn_with_etxtbsy_retry(&mut cmd)
        .map_err(|err| format!("无法启动 `agy -p /usage` 获取配额：{err}"))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_handle = thread::spawn(move || {
        stdout_pipe
            .and_then(|p| io::read_to_string(p).ok())
            .unwrap_or_default()
    });
    let stderr_handle = thread::spawn(move || {
        stderr_pipe
            .and_then(|p| io::read_to_string(p).ok())
            .unwrap_or_default()
    });

    let started = Instant::now();
    let exit_status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err("`agy -p /usage` 获取配额超时".to_string());
                }
                thread::sleep(Duration::from_millis(40));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(format!("等待 `agy -p /usage` 失败：{err}"));
            }
        }
    };

    let stdout_str = stdout_handle.join().unwrap_or_default();
    let stderr_str = stderr_handle.join().unwrap_or_default();
    let trimmed = stdout_str.trim();

    let val = serde_json::from_str::<serde_json::Value>(trimmed)
        .ok()
        .or_else(|| {
            trimmed
                .lines()
                .rev()
                .find(|line| line.trim_start().starts_with('{'))
                .and_then(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
        })
        .ok_or_else(|| {
            let err_hint = stderr_str.lines().next().unwrap_or("").trim();
            format!(
                "`agy -p /usage` 返回非 JSON 输出（exit {:?}）{}",
                exit_status.code(),
                if err_hint.is_empty() {
                    String::new()
                } else {
                    format!(": {err_hint}")
                }
            )
        })?;

    let quota = parse_quota_from_value(&val);
    if !quota.has_any_bucket() {
        return Err("`agy -p /usage` 返回结果缺少有效配额桶".to_string());
    }
    write_quota_cache_atomic(cache_path, &quota)
        .map_err(|err| format!("写入配额缓存失败：{err}"))?;
    Ok(quota)
}

/// Triggers a non-blocking deduplicated background `/usage` quota refresh.
pub fn trigger_background_quota_refresh() -> bool {
    if cfg!(test) {
        return false;
    }
    let Some(cache_path) = quota_cache_path() else {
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
        let _ = refresh_quota_via_agy_with_paths(&agy_bin, &cache_path, Duration::from_secs(20));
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
    pub(crate) tool_calls: Vec<serde_json::Value>,
    #[serde(default)]
    truncated_fields: Vec<String>,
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

        // At EOF, if the latest user prompt has not yet received a completed tool-free response,
        // keep the turn pending so the UI renders the live waiting animation instead of partial replies!
        if is_eof && self.has_user_prompt && !self.completed {
            return true;
        }

        let chosen = self.final_answer.take().or_else(|| {
            if !is_eof {
                self.fallback_partial.take()
            } else {
                None
            }
        });

        if let Some((line_idx, content, content_truncated, ts)) = chosen {
            let thinking = if self.thinking_parts.is_empty() {
                None
            } else {
                Some(self.thinking_parts.join("\n\n"))
            };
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
    let path = transcript_path_in_dir(base_dir, session_id);
    let Ok(file) = File::open(path) else {
        return 0;
    };
    BufReader::new(file).lines().count()
}

/// Checks whether `transcript.jsonl` already recorded a completed tool-free `PLANNER_RESPONSE`
/// (`status == "DONE"`) or a completed `/compact` `CHECKPOINT` (`status == "DONE"`)
/// at or after `baseline_lines` with no newer unfinished turn behind it.
pub(crate) fn find_completed_planner_reply_since_in_dir(
    base_dir: &Path,
    session_id: &str,
    baseline_lines: usize,
    submitted_prompt: &str,
) -> Option<String> {
    let path = transcript_path_in_dir(base_dir, session_id);
    let file = File::open(&path).ok()?;
    let mut latest_completed_reply: Option<(usize, String, bool)> = None;
    let mut pending_turn = false;
    let mut current_turn_is_compact = is_compact_slash_prompt(submitted_prompt);
    let mut checkpoint_done_in_turn = false;

    for (line_idx, line) in BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .enumerate()
        .skip(baseline_lines)
    {
        let Ok(step) = serde_json::from_str::<TranscriptStep>(&line) else {
            continue;
        };
        if step.source == "USER_EXPLICIT" && step.step_type == "USER_INPUT" {
            let user_req = extract_user_request(&step.content);
            current_turn_is_compact = is_compact_slash_prompt(&user_req);
            checkpoint_done_in_turn = false;
            latest_completed_reply = None;
            pending_turn = true;
            continue;
        }
        if step.source == "SYSTEM"
            && step.step_type == "CHECKPOINT"
            && step.status.eq_ignore_ascii_case("DONE")
        {
            if current_turn_is_compact {
                checkpoint_done_in_turn = true;
                if latest_completed_reply.is_none() {
                    latest_completed_reply =
                        Some((line_idx, COMPACT_CHECKPOINT_DONE_REPLY.to_string(), false));
                }
                pending_turn = false;
            }
            continue;
        }
        if step.source == "MODEL" && step.step_type == "PLANNER_RESPONSE" {
            let is_done = step.status.eq_ignore_ascii_case("DONE");
            let has_tools = !step.tool_calls.is_empty();
            let content_truncated = step.truncated_fields.iter().any(|f| f == "content");
            let has_text = !step.content.trim().is_empty() || content_truncated;

            if is_done && !has_tools && has_text {
                latest_completed_reply =
                    Some((line_idx, step.content.trim().to_string(), content_truncated));
                pending_turn = false;
            } else if (has_tools || !is_done) && !checkpoint_done_in_turn {
                latest_completed_reply = None;
                pending_turn = true;
            }
        }
    }

    if pending_turn {
        return None;
    }

    let (target_line_idx, mut text, content_truncated) = latest_completed_reply?;
    if content_truncated {
        let full_path = path.with_file_name("transcript_full.jsonl");
        if let Ok(full_file) = File::open(full_path)
            && let Some(Ok(full_line)) = BufReader::new(full_file).lines().nth(target_line_idx)
            && let Ok(full_step) = serde_json::from_str::<TranscriptStep>(&full_line)
        {
            let full_text = full_step.content.trim().to_string();
            if !full_text.is_empty() {
                text = full_text;
            }
        }
    }

    (!text.trim().is_empty()).then_some(text)
}

pub fn check_session_transcript_stamp(session_id: &str) -> Option<TranscriptStamp> {
    let path = transcript_path_for_session(session_id)?;
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    Some((meta.len(), mtime))
}

pub fn load_session_transcript(session: &SessionItem, default_model: &str) -> SessionTranscript {
    let base_dir = antigravity_cli_dir();
    load_session_transcript_in_dir(base_dir.as_deref(), session, default_model)
}

pub(crate) fn load_session_transcript_in_dir(
    base_dir: Option<&Path>,
    session: &SessionItem,
    default_model: &str,
) -> SessionTranscript {
    let mut detected_model = default_model.to_string();
    let mut context_tokens: u64 = 0;

    let Some(path) = base_dir
        .map(|dir| transcript_path_in_dir(dir, &session.id))
        .filter(|p| p.exists())
    else {
        return SessionTranscript {
            messages: fallback_messages_for_session(session),
            model_name: detected_model,
            context_tokens: 0,
            token_speed_tps: None,
            is_turn_pending: false,
            stamp: None,
        };
    };

    let stamp = fs::metadata(&path)
        .ok()
        .and_then(|m| m.modified().ok().map(|t| (m.len(), t)));

    let Ok(file) = File::open(&path) else {
        return SessionTranscript {
            messages: fallback_messages_for_session(session),
            model_name: detected_model,
            context_tokens: 0,
            token_speed_tps: None,
            is_turn_pending: false,
            stamp,
        };
    };

    let reader = BufReader::new(file);
    let mut messages = Vec::new();
    // Pairs of (line_idx_in_jsonl, message_idx, is_user_input) needing untruncated content
    let mut truncated_targets: Vec<(usize, usize, bool)> = Vec::new();
    let mut turn = PendingAssistantTurn::new(false);
    let mut current_turn_is_compact = false;
    let mut checkpoint_done_in_turn = false;
    let mut turn_gen_tokens: u64 = 0;
    let mut turn_gen_secs: i64 = 0;
    let mut last_measured_tps: Option<f64> = None;
    let mut pending_model_gen: Option<(i64, u64)> = None;

    for (line_idx, line) in reader.lines().map_while(Result::ok).enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(step) = serde_json::from_str::<TranscriptStep>(&line) else {
            continue;
        };

        let step_epoch = parse_iso8601_to_epoch(step.created_at.trim());
        if let (Some((start_ep, out_tok)), Some(end_ep)) = (pending_model_gen.take(), step_epoch)
            && out_tok > 0
            && end_ep >= start_ep
            && (end_ep - start_ep) <= 600
        {
            let dt = (end_ep - start_ep).max(1);
            turn_gen_tokens = turn_gen_tokens.saturating_add(out_tok);
            turn_gen_secs = turn_gen_secs.saturating_add(dt);
        }

        let content_truncated = step.truncated_fields.iter().any(|f| f == "content");
        let ts = format_iso_local_datetime(&step.created_at);

        if step.source == "USER_EXPLICIT" && step.step_type == "USER_INPUT" {
            if let Some(m) = extract_model_selection(&step.content) {
                detected_model = m;
            }
            let user_text = extract_user_request(&step.content);
            if !user_text.is_empty() {
                if turn_gen_tokens > 0 && turn_gen_secs > 0 {
                    last_measured_tps = Some(turn_gen_tokens as f64 / turn_gen_secs as f64);
                }
                turn_gen_tokens = 0;
                turn_gen_secs = 0;

                // Flush any previous user turn as at most ONE assistant reply before starting new turn.
                turn.flush_into(&mut messages, &mut truncated_targets, false);

                current_turn_is_compact = is_compact_slash_prompt(&user_text);
                checkpoint_done_in_turn = false;

                let msg_idx = messages.len();
                messages.push(ChatMessage {
                    role: MessageRole::User,
                    timestamp: ts,
                    thinking: None,
                    content: user_text,
                });
                if content_truncated {
                    truncated_targets.push((line_idx, msg_idx, true));
                }
                turn = PendingAssistantTurn::new(true);
            }
        } else if step.source == "SYSTEM"
            && step.step_type == "CHECKPOINT"
            && step.status.eq_ignore_ascii_case("DONE")
        {
            if step.output_tokens > 0 {
                context_tokens = step.output_tokens;
            }
            if current_turn_is_compact {
                checkpoint_done_in_turn = true;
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
        } else if step.source == "MODEL" && step.step_type == "PLANNER_RESPONSE" {
            if let Some(disp) = resolve_model_slug_to_display(&step.model) {
                detected_model = disp;
            }
            let total_in = step.input_tokens.saturating_add(step.cache_read_tokens);
            if total_in > 0 {
                context_tokens = total_in;
            }
            if step.output_tokens > 0 {
                pending_model_gen = step_epoch.map(|ep| (ep, step.output_tokens));
            }

            let trimmed_thinking = step.thinking.trim();
            if !trimmed_thinking.is_empty() {
                turn.thinking_parts.push(trimmed_thinking.to_string());
            }

            let content = step.content.trim().to_string();
            if step.tool_calls.is_empty() {
                if !content.is_empty() || content_truncated {
                    turn.final_answer = Some((line_idx, content, content_truncated, ts));
                    turn.completed = true;
                }
            } else {
                // Model invoked tools — turn is still actively working! Never emit per-tool reply spam.
                if !checkpoint_done_in_turn {
                    turn.completed = false;
                }
                if !content.is_empty() || content_truncated {
                    turn.fallback_partial = Some((line_idx, content, content_truncated, ts));
                }
            }
        }
    }

    let is_turn_pending = turn.flush_into(&mut messages, &mut truncated_targets, true);

    if !truncated_targets.is_empty() {
        let full_path = path.with_file_name("transcript_full.jsonl");
        if let Ok(full_file) = File::open(full_path) {
            let full_reader = BufReader::new(full_file);
            let mut target_pos = 0usize;
            for (idx, full_line) in full_reader.lines().map_while(Result::ok).enumerate() {
                if target_pos >= truncated_targets.len() {
                    break;
                }
                let (want_line, msg_idx, is_user) = truncated_targets[target_pos];
                if idx == want_line {
                    if let Ok(full_step) = serde_json::from_str::<TranscriptStep>(&full_line) {
                        if is_user {
                            if let Some(m) = extract_model_selection(&full_step.content) {
                                detected_model = m;
                            }
                            let full_req = extract_user_request(&full_step.content);
                            if !full_req.is_empty() {
                                messages[msg_idx].content = full_req;
                            }
                        } else {
                            let full_text = full_step.content.trim().to_string();
                            if !full_text.is_empty() {
                                messages[msg_idx].content = full_text;
                            }
                        }
                    }
                    target_pos += 1;
                }
            }
        }
    }

    if let Some((start_ep, out_tok)) = pending_model_gen.take()
        && let Some((_, mtime)) = stamp
        && let Some(end_ep) = mtime
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs() as i64)
        && out_tok > 0
        && end_ep >= start_ep
        && (end_ep - start_ep) <= 600
    {
        let dt = (end_ep - start_ep).max(1);
        turn_gen_tokens = turn_gen_tokens.saturating_add(out_tok);
        turn_gen_secs = turn_gen_secs.saturating_add(dt);
    }

    let token_speed_tps = if turn_gen_tokens > 0 && turn_gen_secs > 0 {
        Some(turn_gen_tokens as f64 / turn_gen_secs as f64)
    } else {
        last_measured_tps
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

fn load_cached_transcript_tokens(path: &Path) -> Option<CachedTranscriptTokens> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let stamp: TranscriptStamp = (meta.len(), modified);

    let cache = SESSION_TOKEN_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some((cached_stamp, cached)) = guard.get(path)
        && *cached_stamp == stamp
    {
        return Some(cached.clone());
    }

    let file = File::open(path).ok()?;
    let mut cached = CachedTranscriptTokens::default();
    let mut active_model = String::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(step) = serde_json::from_str::<TranscriptStep>(&line) else {
            continue;
        };
        if !step.content.is_empty()
            && let Some(m) = extract_model_selection(&step.content)
        {
            active_model = m;
        }
        if step.input_tokens == 0 && step.cache_read_tokens == 0 && step.output_tokens == 0 {
            continue;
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
        cached
            .by_model
            .entry(norm_model.clone())
            .or_default()
            .add_assign(&step_tot);

        let local_dt = format_iso_local_datetime(&step.created_at);
        if local_dt.len() >= 10 && local_dt.as_bytes()[4] == b'-' && local_dt.as_bytes()[7] == b'-'
        {
            let ymd = local_dt[..10].to_string();
            cached
                .by_ymd
                .entry(ymd.clone())
                .or_default()
                .add_assign(&step_tot);
            cached
                .by_ymd_model
                .entry(ymd.clone())
                .or_default()
                .entry(norm_model)
                .or_default()
                .add_assign(&step_tot);
            if ymd > cached.last_ymd {
                cached.last_ymd = ymd;
            }
        }
    }

    if let Ok(mut guard) = cache.lock() {
        guard.insert(path.to_path_buf(), (stamp, cached.clone()));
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

pub(crate) fn path_stamp(path: &Path) -> Option<TranscriptStamp> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    Some((meta.len(), modified))
}

/// Aggregates total, today, 7-day, current-session, and ranked per-session token usage from `transcript.jsonl` files,
/// rolling subagent sessions (via SQLite `parent_conversation_id`) up into their parent root session.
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

    let mut prev_state = token_ledger_cache()
        .lock()
        .ok()
        .and_then(|guard| guard.get(cli_dir).cloned())
        .unwrap_or_default();

    let brain_unchanged =
        prev_state.brain_dir_stamp == brain_dir_stamp && brain_dir_stamp.is_some();
    if !brain_unchanged {
        let mut scanned = BTreeSet::new();
        if let Ok(rd) = fs::read_dir(&brain_dir) {
            for entry in rd.flatten() {
                if entry.path().is_dir()
                    && let Some(sid) = entry.file_name().to_str()
                    && !sid.starts_with('.')
                {
                    scanned.insert(sid.to_string());
                }
            }
        }
        prev_state.brain_ids = scanned;
        prev_state.brain_dir_stamp = brain_dir_stamp;
    }

    let mut seen_ids: BTreeSet<String> = prev_state.brain_ids.clone();
    for sid in &session_ids {
        seen_ids.insert(sid.clone());
    }

    let db_unchanged = prev_state.db_stamp == db_stamp;
    if !db_unchanged {
        prev_state.parent_map.clear();
        prev_state.hidden_companion_ids.clear();
        if db_path.is_file()
            && let Ok(conn) = Connection::open_with_flags(
                &db_path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
        {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT conversation_id, COALESCE(parent_conversation_id, '')
                 FROM conversation_summaries
                 WHERE parent_conversation_id IS NOT NULL AND parent_conversation_id != ''",
            ) && let Ok(rows) = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            }) {
                for (cid, parent) in rows.flatten() {
                    if !cid.is_empty() && !parent.is_empty() {
                        prev_state.parent_map.insert(cid, parent);
                    }
                }
            }
            let (dynamic_agent, _) = resolve_companion_agent_identity();
            if let Ok(mut stmt) = conn.prepare(
                "SELECT conversation_id
                 FROM conversation_summaries
                 WHERE agent_name = ?1
                    OR agent_name = ?2
                    OR workspace_uris LIKE '%ratatui-anticli-companion%'",
            ) && let Ok(rows) = stmt
                .query_map(params![COMPANION_AGENT_NAME, dynamic_agent], |row| {
                    row.get::<_, String>(0)
                })
            {
                for cid in rows.flatten() {
                    if !cid.is_empty() {
                        prev_state.hidden_companion_ids.insert(cid);
                    }
                }
            }
        }
        prev_state.db_stamp = db_stamp;
    }

    let mut stamps_changed = !brain_unchanged
        || !db_unchanged
        || prev_state.last_key.as_ref() != Some(&req_key)
        || prev_state.transcript_stamps.len() != seen_ids.len();
    let mut fresh_stamps: HashMap<String, Option<TranscriptStamp>> =
        HashMap::with_capacity(seen_ids.len());
    for sid in &seen_ids {
        if prev_state.hidden_companion_ids.contains(sid) {
            fresh_stamps.insert(sid.clone(), None);
            continue;
        }
        let st = path_stamp(&transcript_path_in_dir(cli_dir, sid));
        if !stamps_changed && prev_state.transcript_stamps.get(sid) != Some(&st) {
            stamps_changed = true;
        }
        fresh_stamps.insert(sid.clone(), st);
    }
    if !stamps_changed {
        return prev_state.summary;
    }

    let mut summary = TokenUsageSummary::default();
    let parent_map = &prev_state.parent_map;
    let hidden_companion_ids = &prev_state.hidden_companion_ids;

    let resolve_owner = |sid: &str| -> String {
        let mut cur = sid.to_string();
        for _ in 0..8 {
            let Some(parent) = parent_map.get(&cur) else {
                break;
            };
            if parent.is_empty() || parent == &cur {
                break;
            }
            cur = parent.clone();
        }
        cur
    };

    let mut per_session_map: HashMap<String, (TokenBucketTotals, String)> = HashMap::new();
    let mut today_session_map: HashMap<String, TokenBucketTotals> = HashMap::new();
    let mut all_model_map: HashMap<String, TokenBucketTotals> = HashMap::new();
    let mut today_model_map: HashMap<String, TokenBucketTotals> = HashMap::new();
    let mut current_model_map: HashMap<String, TokenBucketTotals> = HashMap::new();

    for sid in &seen_ids {
        if hidden_companion_ids.contains(sid) {
            continue;
        }
        let path = transcript_path_in_dir(cli_dir, sid);
        let Some(cached) = load_cached_transcript_tokens(&path) else {
            continue;
        };
        if cached.totals.total() == 0 {
            continue;
        }
        summary.all_time.add_assign(&cached.totals);
        for (model, bucket) in &cached.by_model {
            all_model_map
                .entry(model.clone())
                .or_default()
                .add_assign(bucket);
        }
        let owner_sid = resolve_owner(sid);
        for (ymd, bucket) in &cached.by_ymd {
            *summary.daily_totals.entry(ymd.clone()).or_insert(0) += bucket.total();
            if ymd == today_ymd {
                summary.today.add_assign(bucket);
                today_session_map
                    .entry(owner_sid.clone())
                    .or_default()
                    .add_assign(bucket);
            }
            if !cutoff_7d_ymd.is_empty() && ymd.as_str() >= cutoff_7d_ymd {
                summary.last_7d.add_assign(bucket);
            }
        }
        if let Some(today_models) = cached.by_ymd_model.get(today_ymd) {
            for (model, bucket) in today_models {
                today_model_map
                    .entry(model.clone())
                    .or_default()
                    .add_assign(bucket);
            }
        }
        if active_session_id == Some(owner_sid.as_str()) {
            summary.current_session.add_assign(&cached.totals);
            for (model, bucket) in &cached.by_model {
                current_model_map
                    .entry(model.clone())
                    .or_default()
                    .add_assign(bucket);
            }
        }
        let entry = per_session_map
            .entry(owner_sid)
            .or_insert_with(|| (TokenBucketTotals::default(), String::new()));
        entry.0.add_assign(&cached.totals);
        if cached.last_ymd > entry.1 {
            entry.1 = cached.last_ymd;
        }
    }

    let sort_models = |map: HashMap<String, TokenBucketTotals>| -> Vec<ModelTokenSummary> {
        let mut out: Vec<ModelTokenSummary> = map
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
    summary.all_time_by_model = sort_models(all_model_map);
    summary.today_by_model = sort_models(today_model_map);
    summary.current_session_by_model = sort_models(current_model_map);

    summary.today_per_session = today_session_map
        .into_iter()
        .filter(|(_, t)| t.total() > 0)
        .map(|(session_id, totals)| SessionTokenSummary {
            session_id,
            totals,
            last_active_ymd: today_ymd.to_string(),
        })
        .collect();
    summary.today_per_session.sort_by(|a, b| {
        b.totals
            .total()
            .cmp(&a.totals.total())
            .then_with(|| a.session_id.cmp(&b.session_id))
    });

    summary.per_session = per_session_map
        .into_iter()
        .map(
            |(session_id, (totals, last_active_ymd))| SessionTokenSummary {
                session_id,
                totals,
                last_active_ymd,
            },
        )
        .collect();

    summary.per_session.sort_by(|a, b| {
        b.totals
            .total()
            .cmp(&a.totals.total())
            .then_with(|| b.last_active_ymd.cmp(&a.last_active_ymd))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    summary.session_count = summary.per_session.len();

    prev_state.last_key = Some(req_key);
    prev_state.transcript_stamps = fresh_stamps;
    prev_state.summary = summary.clone();
    if let Ok(mut guard) = token_ledger_cache().lock() {
        guard.insert(cli_dir.to_path_buf(), prev_state);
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
    let today_ymd = today_local_ymd_str();
    let cutoff_7d_ymd = local_ymd_days_ago(6);
    collect_token_usage_summary_in_dir(
        &cli_dir,
        sessions,
        active_session_id,
        &today_ymd,
        &cutoff_7d_ymd,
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

fn unquote_tool_arg(val: Option<&serde_json::Value>) -> String {
    let raw = match val {
        Some(serde_json::Value::String(s)) => s.trim().to_string(),
        Some(serde_json::Value::Number(n)) => return n.to_string(),
        Some(serde_json::Value::Bool(b)) => return b.to_string(),
        _ => return String::new(),
    };
    if let Ok(inner) = serde_json::from_str::<String>(&raw) {
        return inner.trim().to_string();
    }
    raw.trim_matches('"').trim().to_string()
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
    let trimmed = path_str.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = Path::new(trimmed)
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    if parts.len() >= 2 {
        format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        basename_display(trimmed)
    }
}

fn parse_update_steps_arg(args: Option<&serde_json::Value>) -> Option<Vec<LiveChecklistItem>> {
    let steps_val = args.and_then(|a| a.get("steps"))?;
    let parsed_val;
    let arr = match steps_val {
        serde_json::Value::Array(items) => items,
        serde_json::Value::String(raw) => {
            let trimmed = raw.trim();
            let unquoted = serde_json::from_str::<String>(trimmed)
                .ok()
                .unwrap_or_else(|| trimmed.to_string());
            parsed_val = serde_json::from_str::<serde_json::Value>(&unquoted).ok()?;
            parsed_val.as_array()?
        }
        _ => return None,
    };

    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .map(clean_step_text_field)
            .unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        let status = item
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let state = match status.as_str() {
            "done" | "completed" => LiveStepState::Done,
            "in_progress" | "running" | "active" => LiveStepState::Running,
            "failed" | "error" => LiveStepState::Failed,
            "skipped" => LiveStepState::Skipped,
            _ => LiveStepState::Pending,
        };
        out.push(LiveChecklistItem { title, state });
    }
    (!out.is_empty()).then_some(out)
}

fn describe_tool_call_cli(tc: &serde_json::Value) -> Option<(String, String)> {
    let name = tc.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
    if name.is_empty() {
        return None;
    }
    let args = tc.get("args");
    let path_str =
        unquote_tool_arg(args.and_then(|a| a.get("Path").or_else(|| a.get("AbsolutePath"))));
    let target_file = unquote_tool_arg(args.and_then(|a| a.get("TargetFile")));

    let pair = match name {
        "read_file" | "view_file" => {
            let p = if !path_str.is_empty() {
                short_path_display(&path_str)
            } else {
                "文件".to_string()
            };
            let start_l = unquote_tool_arg(args.and_then(|a| a.get("StartLine")));
            let end_l = unquote_tool_arg(args.and_then(|a| a.get("EndLine")));
            let detail = match (start_l.is_empty(), end_l.is_empty()) {
                (false, false) => format!("{p} (L{start_l}-L{end_l})"),
                (false, true) => format!("{p} (L{start_l}+)"),
                _ => p,
            };
            ("Read".to_string(), detail)
        }
        "edit_file" | "replace_file_content" | "multi_replace_file_content" => {
            let raw_p = if !path_str.is_empty() {
                path_str
            } else {
                target_file
            };
            let p = if raw_p.is_empty() {
                "代码文件".to_string()
            } else {
                short_path_display(&raw_p)
            };
            ("Edit".to_string(), p)
        }
        "write_file" | "write_to_file" => {
            let raw_p = if !path_str.is_empty() {
                path_str
            } else {
                target_file
            };
            let p = if raw_p.is_empty() {
                "新文件".to_string()
            } else {
                short_path_display(&raw_p)
            };
            ("Write".to_string(), p)
        }
        "run_command" => {
            let summary = unquote_tool_arg(args.and_then(|a| a.get("toolSummary")));
            let detail = if !summary.is_empty() {
                truncate_chars_with_ellipsis(&summary, 36)
            } else {
                let cmd_line = unquote_tool_arg(args.and_then(|a| a.get("CommandLine")));
                if cmd_line.is_empty() {
                    "终端命令".to_string()
                } else {
                    truncate_chars_with_ellipsis(&cmd_line, 36)
                }
            };
            ("Bash".to_string(), detail)
        }
        "grep_search" => {
            let query = unquote_tool_arg(args.and_then(|a| a.get("Query")));
            let spath = unquote_tool_arg(args.and_then(|a| a.get("SearchPath")));
            let detail = if !query.is_empty() && !spath.is_empty() {
                format!(
                    "{} @ {}",
                    truncate_chars_with_ellipsis(&query, 20),
                    basename_display(&spath)
                )
            } else if !query.is_empty() {
                truncate_chars_with_ellipsis(&query, 32)
            } else {
                short_path_display(&spath)
            };
            ("Grep".to_string(), detail)
        }
        "find_by_name" => {
            let pat = unquote_tool_arg(args.and_then(|a| a.get("Pattern")));
            let dir = unquote_tool_arg(args.and_then(|a| a.get("SearchDirectory")));
            let detail = if !pat.is_empty() && !dir.is_empty() {
                format!(
                    "{} @ {}",
                    truncate_chars_with_ellipsis(&pat, 20),
                    basename_display(&dir)
                )
            } else if !pat.is_empty() {
                truncate_chars_with_ellipsis(&pat, 32)
            } else {
                short_path_display(&dir)
            };
            ("Find".to_string(), detail)
        }
        "list_dir" => {
            let dir = unquote_tool_arg(args.and_then(|a| a.get("DirectoryPath")));
            let detail = if dir.is_empty() {
                "目录".to_string()
            } else {
                short_path_display(&dir)
            };
            ("List".to_string(), detail)
        }
        "search_web" => {
            let q = unquote_tool_arg(args.and_then(|a| a.get("query")));
            ("Web".to_string(), truncate_chars_with_ellipsis(&q, 32))
        }
        "invoke_subagent" => {
            let role = unquote_tool_arg(args.and_then(|a| a.get("Role")));
            let kind = unquote_tool_arg(args.and_then(|a| a.get("TypeName")));
            let detail = match (role.is_empty(), kind.is_empty()) {
                (false, false) => format!("{role} ({kind})"),
                (false, true) => role,
                (true, false) => kind,
                (true, true) => "子智能体".to_string(),
            };
            (
                "Agent".to_string(),
                truncate_chars_with_ellipsis(&detail, 34),
            )
        }
        "manage_task" => {
            let act = unquote_tool_arg(args.and_then(|a| a.get("Action")));
            ("Task".to_string(), act)
        }
        "manage_subagents" => {
            let act = unquote_tool_arg(args.and_then(|a| a.get("Action")));
            ("Agent".to_string(), format!("manage:{act}"))
        }
        "send_message" => {
            let rec = unquote_tool_arg(args.and_then(|a| a.get("Recipient")));
            (
                "Agent".to_string(),
                if rec.is_empty() {
                    "发送协同消息".to_string()
                } else {
                    format!("msg -> {}", truncate_chars_with_ellipsis(&rec, 20))
                },
            )
        }
        "exit_plan_mode" => ("Plan".to_string(), "完成规划，切换执行阶段".to_string()),
        "enter_plan_mode" => ("Plan".to_string(), "进入方案评审模式".to_string()),
        "ask_question" => {
            let first_q = args
                .and_then(|a| a.get("questions"))
                .and_then(|q| match q {
                    serde_json::Value::Array(arr) => arr.first().cloned(),
                    serde_json::Value::String(s) => {
                        serde_json::from_str::<Vec<serde_json::Value>>(s)
                            .ok()
                            .and_then(|v| v.into_iter().next())
                    }
                    _ => None,
                })
                .and_then(|item| {
                    item.get("question")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| "等待用户选择".to_string());
            (
                "Ask".to_string(),
                truncate_chars_with_ellipsis(&first_q, 34),
            )
        }
        "call_mcp_tool" => {
            let srv = unquote_tool_arg(args.and_then(|a| a.get("ServerName")));
            let tool = unquote_tool_arg(args.and_then(|a| a.get("ToolName")));
            let detail = match (srv.is_empty(), tool.is_empty()) {
                (false, false) => format!("{srv}/{tool}"),
                (true, false) => tool,
                _ => "MCP 工具".to_string(),
            };
            ("MCP".to_string(), truncate_chars_with_ellipsis(&detail, 34))
        }
        _ => {
            let fallback_arg = args
                .and_then(|a| a.as_object())
                .and_then(|map| {
                    map.values()
                        .map(|v| unquote_tool_arg(Some(v)))
                        .find(|s| !s.is_empty())
                })
                .unwrap_or_default();
            (
                name.to_string(),
                truncate_chars_with_ellipsis(&fallback_arg, 32),
            )
        }
    };
    Some(pair)
}

pub(crate) fn summarize_tool_result_step(
    status: &str,
    content: &str,
) -> (LiveStepState, Option<String>) {
    let st_upper = status.trim().to_ascii_uppercase();
    let running_bg = content.contains("Tool is running as a background task");
    if running_bg || matches!(st_upper.as_str(), "RUNNING" | "PENDING" | "ACTIVE") {
        let note = running_bg.then(|| "后台运行中".to_string());
        return (LiveStepState::Running, note);
    }
    if content.contains(RATATUI_ASK_ANSWER_PREFIX) {
        let note = if content.contains("cancelled") {
            "已跳过"
        } else {
            "已提交选择"
        };
        return (LiveStepState::Done, Some(note.to_string()));
    }
    if matches!(st_upper.as_str(), "ERROR" | "FAILED" | "CANCELLED") {
        return (LiveStepState::Failed, Some("失败".to_string()));
    }

    if let Some(pos) = content.find("Command exited with code ") {
        let rest = &content[pos + "Command exited with code ".len()..];
        let code_str: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-')
            .collect();
        if let Ok(code) = code_str.parse::<i32>() {
            if code != 0 {
                return (LiveStepState::Failed, Some(format!("exit {code}")));
            }
            return (LiveStepState::Done, Some("exit 0".to_string()));
        }
    }
    if content.contains("Made ") && content.contains(" replacement") {
        return (LiveStepState::Done, Some("已替换".to_string()));
    }
    if content.starts_with("Error:") || content.contains("\nError:") {
        return (LiveStepState::Failed, Some("错误".to_string()));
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
        if step.source == "USER_EXPLICIT" && step.step_type == "USER_INPUT" {
            self.checklist.clear();
            self.tool_steps.clear();
            self.pending_tool_indices.clear();
            self.latest_thinking.clear();
            self.latest_commentary.clear();
            return;
        }
        if step.source == "SYSTEM" && step.step_type == "CHECKPOINT" {
            self.tool_steps.push(LiveToolStep {
                tool_label: "Checkpoint".to_string(),
                detail: "上下文压缩检查点".to_string(),
                state: LiveStepState::Done,
                result_note: None,
            });
        } else if step.source == "MODEL" && step.step_type == "PLANNER_RESPONSE" {
            let tk = step.thinking.trim();
            if !tk.is_empty() {
                self.latest_thinking =
                    clean_step_text_field(&truncate_chars_with_ellipsis(tk, 160));
            }
            let body = step.content.trim();
            if !body.is_empty() && !step.tool_calls.is_empty() {
                let first_line = body
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("");
                if !first_line.is_empty() {
                    self.latest_commentary =
                        clean_step_text_field(&truncate_chars_with_ellipsis(first_line, 140));
                }
            }
            for tc in &step.tool_calls {
                let name = tc.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
                if name == "update_steps" {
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
    let cache = DB_CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let needs_open = !matches!(
        guard.as_ref(),
        Some(c) if c.path == db_path && c.file_id == fid
    );
    if needs_open {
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

/// Reads the live transcript and child subagent steps under `cli_dir` passively
/// using an incremental `(dev, ino, byte_offset)` tailer and persistent read-only SQLite connection.
pub(crate) fn extract_live_turn_activity_in_dir(
    cli_dir: &Path,
    session_id: &str,
    _user_prompt: &str,
    _exec_mode: ExecutionMode,
    elapsed_secs: u64,
) -> LiveTurnActivity {
    let tpath = transcript_path_in_dir(cli_dir, session_id);
    let cursor = if let Ok(meta) = fs::metadata(&tpath) {
        let file_len = meta.len();
        let fid = file_dev_ino(&meta);
        let mut cache_guard = transcript_tail_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = cache_guard.entry(tpath.clone()).or_default();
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
                let bytes_read = match reader.read_line(&mut line_buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let ends_newline = line_buf.ends_with('\n');
                let trimmed = line_buf.trim();
                if trimmed.is_empty() {
                    if ends_newline {
                        entry.byte_offset += bytes_read as u64;
                    }
                    continue;
                }
                match serde_json::from_str::<TranscriptStep>(trimmed) {
                    Ok(step) => {
                        entry.byte_offset += bytes_read as u64;
                        entry.line_count += 1;
                        entry.ingest_step(&step);
                    }
                    Err(_) if ends_newline => {
                        entry.byte_offset += bytes_read as u64;
                        entry.line_count += 1;
                    }
                    Err(_) => {
                        // Incomplete mid-write trailing line without newline: retry next poll.
                        break;
                    }
                }
            }
        }
        entry.clone()
    } else {
        if let Ok(mut cache_guard) = transcript_tail_cache().lock() {
            cache_guard.remove(&tpath);
        }
        TranscriptTailCursor::default()
    };

    let line_count = cursor.line_count;
    let checklist = cursor.checklist;
    let total_tool_count = cursor.tool_steps.len();
    let mut tool_steps = cursor.tool_steps;
    if tool_steps.len() > 8 {
        let keep_from = tool_steps.len() - 8;
        tool_steps.drain(..keep_from);
    }
    let latest_thinking = cursor.latest_thinking;
    let latest_commentary = cursor.latest_commentary;

    let mut subagent_steps: u64 = 0;
    let mut subagent_notes: Vec<String> = Vec::new();
    let db_path = cli_dir.join("conversation_summaries.db");
    if !session_id.is_empty() {
        let _ = with_cached_readonly_sqlite(&db_path, |conn| {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT COALESCE(agent_name, ''), COALESCE(step_count, 0)
                 FROM conversation_summaries
                 WHERE parent_conversation_id = ?1
                 ORDER BY last_modified_time DESC",
            ) && let Ok(rows) = stmt.query_map(params![session_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            }) {
                for (agent_name, steps) in rows.flatten() {
                    let sc = steps.max(0) as u64;
                    subagent_steps = subagent_steps.saturating_add(sc);
                    if subagent_notes.len() < 3 && sc > 0 {
                        let lbl = if agent_name.trim().is_empty() {
                            "子智能体"
                        } else {
                            agent_name.trim()
                        };
                        subagent_notes.push(format!("{lbl}({sc}步)"));
                    }
                }
            }
        });
    }

    let local_progress = if let Some(last_step) = tool_steps.last() {
        let mut msg = if last_step.detail.is_empty() {
            last_step.tool_label.clone()
        } else {
            format!("{} {}", last_step.tool_label, last_step.detail)
        };
        if subagent_steps > 0 {
            msg.push_str(&format!("（子智能体已推进 {subagent_steps} 步）"));
        }
        msg
    } else if !latest_thinking.is_empty() {
        format!(
            "已进入深度思考：{}",
            truncate_chars_with_ellipsis(&latest_thinking, 36)
        )
    } else {
        format!("已接收请求，正在组织推演思路（已等待 {elapsed_secs}s）…")
    };

    LiveTurnActivity {
        signature: (line_count, subagent_steps),
        local_progress,
        latest_thinking,
        latest_commentary,
        checklist,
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
    let Some(cli_dir) = antigravity_cli_dir() else {
        return LiveTurnActivity::default();
    };
    extract_live_turn_activity_in_dir(&cli_dir, session_id, user_prompt, exec_mode, elapsed_secs)
}
