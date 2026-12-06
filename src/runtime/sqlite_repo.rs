use crate::domain::{
    CreatedSessionRecord, SessionItem, civil_from_days, encode_workspace_uris_json,
    format_iso_local_datetime, group_sessions_by_workspace, now_local_datetime_str,
    parse_workspace_uris,
};
use crate::runtime::agy_pool::{has_alive_persistent_agy_worker, validate_session_id};
use crate::runtime::antigravity_cli_dir;
use crate::runtime::json_store::{
    atomic_write_bytes, load_custom_session_titles_in_dir, load_json_or_default,
    save_custom_session_titles_in_dir, save_json_atomic,
};
use crate::runtime::transcript_tail::transcript_path_in_dir;
use rusqlite::{Connection, OpenFlags, params};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn default_db_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|dir| dir.join("conversation_summaries.db"))
}

/// Generates an RFC 4122 v4 UUID using Linux kernel `/proc/sys/kernel/random/uuid` (with deterministic-safe fallback).
pub fn generate_session_uuid() -> String {
    if let Ok(raw) = fs::read_to_string("/proc/sys/kernel/random/uuid") {
        let trimmed = raw.trim();
        if trimmed.len() == 36 {
            return trimmed.to_string();
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(1);
    let pid = std::process::id() as u128;
    let mixed = nanos ^ (pid << 48);
    format!(
        "{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
        (mixed >> 96) as u32,
        ((mixed >> 80) & 0xffff) as u16,
        ((mixed >> 68) & 0x0fff) as u16,
        ((mixed >> 56) & 0x0fff) as u16,
        (mixed & 0xffff_ffff_ffff) as u64
    )
}

pub(crate) fn load_created_sessions_in_dir(
    base_dir: &Path,
) -> BTreeMap<String, CreatedSessionRecord> {
    load_json_or_default(&base_dir.join("ratatui_created_sessions.json"))
}

pub(crate) fn save_created_sessions_in_dir(
    base_dir: &Path,
    records: &BTreeMap<String, CreatedSessionRecord>,
) -> io::Result<()> {
    save_json_atomic(&base_dir.join("ratatui_created_sessions.json"), records)
}

pub(crate) fn inspect_transcript_fallback(
    base_dir: &Path,
    session_id: &str,
) -> Option<(usize, String, String)> {
    let path = transcript_path_in_dir(base_dir, session_id);
    let meta = fs::metadata(&path).ok()?;
    if meta.len() == 0 {
        return None;
    }
    let file = File::open(&path).ok()?;
    let mut count = 0usize;
    let mut last_created_iso = String::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        count += 1;
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
            && let Some(ts) = val.get("created_at").and_then(|v| v.as_str())
            && !ts.trim().is_empty()
        {
            last_created_iso = ts.trim().to_string();
        }
    }
    if count == 0 {
        return None;
    }
    let raw_iso = if !last_created_iso.is_empty() {
        last_created_iso
    } else if let Ok(modified) = meta.modified()
        && let Ok(dur) = modified.duration_since(UNIX_EPOCH)
    {
        let secs = dur.as_secs() as i64;
        let days = secs.div_euclid(86_400);
        let tod = secs.rem_euclid(86_400);
        let (y, m, d) = civil_from_days(days);
        format!(
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
            tod / 3600,
            (tod % 3600) / 60,
            tod % 60
        )
    } else {
        now_local_datetime_str().replace(' ', "T")
    };
    let local_dt = format_iso_local_datetime(&raw_iso);
    let db_dt = raw_iso
        .replace('T', " ")
        .strip_suffix('Z')
        .map(|s| format!("{s}+00:00"))
        .unwrap_or_else(|| raw_iso.replace('T', " "));
    Some((count, local_dt, db_dt))
}

/// Creates a brand-new session bound to `workspace` inside `base_dir`, recording it in
/// `brain/`, `conversation_summaries.db`, and `ratatui_created_sessions.json`.
pub fn create_session_in_dir(
    base_dir: &Path,
    workspace: &str,
    title: &str,
) -> io::Result<SessionItem> {
    let session_id = generate_session_uuid();
    validate_session_id(&session_id)?;
    let updated_local = now_local_datetime_str();
    let item = SessionItem {
        id: session_id.clone(),
        title: title.to_string(),
        preview: String::new(),
        workspace: workspace.to_string(),
        updated_at: updated_local.clone(),
    };

    let logs_dir = base_dir
        .join("brain")
        .join(&session_id)
        .join(".system_generated")
        .join("logs");
    let _ = fs::create_dir_all(logs_dir);

    let mut created = load_created_sessions_in_dir(base_dir);
    created.insert(
        session_id.clone(),
        CreatedSessionRecord {
            workspace: workspace.to_string(),
            title: title.to_string(),
            created_at: updated_local,
        },
    );
    let _ = save_created_sessions_in_dir(base_dir, &created);

    let db_path = base_dir.join("conversation_summaries.db");
    if db_path.exists()
        && let Ok(conn) = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
    {
        let ws_uris_json = encode_workspace_uris_json(workspace);
        let app_dir = base_dir.to_string_lossy().into_owned();
        let _ = conn.execute(
            "INSERT OR REPLACE INTO conversation_summaries (
                conversation_id, title, preview, step_count,
                last_modified_time, workspace_uris, status, source,
                project_id, agent_name, parent_conversation_id, nesting_depth,
                battle_id, winning_conversation_id, not_fully_idle, killed,
                last_user_input_time, last_user_input_step_index, app_data_dir, group_id
             ) VALUES (
                ?1, ?2, '', 0,
                strftime('%Y-%m-%d %H:%M:%f+00:00', 'now'), ?3, 'DONE', 'ratatui-anticli',
                '', '', '', 0,
                '', '', 0, 0,
                strftime('%Y-%m-%d %H:%M:%f+00:00', 'now'), -1, ?4, ''
             )",
            params![session_id, title, ws_uris_json, app_dir],
        );
    }

    Ok(item)
}

/// Creates a brand-new session bound to `workspace` and persists it in `brain/` + `conversation_summaries.db`.
pub fn create_session_in_storage(workspace: &str, title: &str) -> io::Result<SessionItem> {
    let Some(base_dir) = antigravity_cli_dir() else {
        let session_id = generate_session_uuid();
        validate_session_id(&session_id)?;
        return Ok(SessionItem {
            id: session_id,
            title: title.to_string(),
            preview: String::new(),
            workspace: workspace.to_string(),
            updated_at: now_local_datetime_str(),
        });
    };
    create_session_in_dir(&base_dir, workspace, title)
}

pub(crate) fn format_pbtxt_title(new_title: &str) -> String {
    let normalized = new_title.replace(['\r', '\n'], " ");
    let clean = normalized.trim();
    let escaped = clean.replace('\\', "\\\\").replace('"', "\\\"");
    format!("title:\"{escaped}\"\n")
}

pub(crate) fn trim_ascii_start_bytes(mut s: &[u8]) -> &[u8] {
    while let Some((&b, rest)) = s.split_first() {
        if b == b' ' || b == b'\t' {
            s = rest;
        } else {
            break;
        }
    }
    s
}

/// Parses a `title: "..."` field from an Antigravity `.pbtxt` annotation file,
/// supporting both raw UTF-8 strings and Protobuf TextFormat escapes (`\"`, `\\`, `\n`, `\xHH`, octal `\347`).
pub fn parse_pbtxt_title(raw: &[u8]) -> Option<String> {
    for raw_line in raw.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        let line = trim_ascii_start_bytes(line);
        if line.is_empty() || line.starts_with(b"#") {
            continue;
        }
        let Some(after_key) = line.strip_prefix(b"title") else {
            continue;
        };
        if after_key
            .first()
            .is_some_and(|&b| b != b' ' && b != b'\t' && b != b':')
        {
            continue;
        }
        let after_key = trim_ascii_start_bytes(after_key);
        let Some(after_colon) = after_key.strip_prefix(b":") else {
            continue;
        };
        let mut cursor = trim_ascii_start_bytes(after_colon);
        let mut out: Vec<u8> = Vec::new();
        let mut parsed_any_quote = false;

        while let Some(&quote) = cursor.first() {
            if quote != b'"' && quote != b'\'' {
                break;
            }
            parsed_any_quote = true;
            let mut i = 1usize;
            let mut closed = false;
            while i < cursor.len() {
                let b = cursor[i];
                if b == quote {
                    i += 1;
                    closed = true;
                    break;
                }
                if b == b'\\' {
                    i += 1;
                    if i >= cursor.len() {
                        break;
                    }
                    let esc = cursor[i];
                    match esc {
                        b'a' => {
                            out.push(0x07);
                            i += 1;
                        }
                        b'b' => {
                            out.push(0x08);
                            i += 1;
                        }
                        b'f' => {
                            out.push(0x0c);
                            i += 1;
                        }
                        b'n' => {
                            out.push(b'\n');
                            i += 1;
                        }
                        b'r' => {
                            out.push(b'\r');
                            i += 1;
                        }
                        b't' => {
                            out.push(b'\t');
                            i += 1;
                        }
                        b'v' => {
                            out.push(0x0b);
                            i += 1;
                        }
                        b'\\' | b'"' | b'\'' | b'?' => {
                            out.push(esc);
                            i += 1;
                        }
                        b'x' | b'X' => {
                            let mut val = 0u8;
                            let mut digits = 0usize;
                            while digits < 2 && i + 1 + digits < cursor.len() {
                                let d = cursor[i + 1 + digits];
                                if let Some(n) = (d as char).to_digit(16) {
                                    val = val * 16 + (n as u8);
                                    digits += 1;
                                } else {
                                    break;
                                }
                            }
                            if digits > 0 {
                                out.push(val);
                                i += 1 + digits;
                            } else {
                                out.push(esc);
                                i += 1;
                            }
                        }
                        b'u' | b'U' => {
                            let expected = if esc == b'u' { 4 } else { 8 };
                            if i + expected < cursor.len()
                                && let Ok(hex) =
                                    std::str::from_utf8(&cursor[i + 1..i + 1 + expected])
                                && let Ok(cp) = u32::from_str_radix(hex, 16)
                                && let Some(ch) = char::from_u32(cp)
                            {
                                let mut buf = [0u8; 4];
                                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                                i += 1 + expected;
                            } else {
                                out.push(esc);
                                i += 1;
                            }
                        }
                        b'0'..=b'7' => {
                            let mut val = 0u16;
                            let mut digits = 0usize;
                            while digits < 3 && i + digits < cursor.len() {
                                let d = cursor[i + digits];
                                if (b'0'..=b'7').contains(&d) {
                                    val = val * 8 + u16::from(d - b'0');
                                    digits += 1;
                                } else {
                                    break;
                                }
                            }
                            out.push((val & 0xff) as u8);
                            i += digits;
                        }
                        other => {
                            out.push(other);
                            i += 1;
                        }
                    }
                } else {
                    out.push(b);
                    i += 1;
                }
            }
            if !closed {
                break;
            }
            cursor = trim_ascii_start_bytes(&cursor[i..]);
        }

        if parsed_any_quote {
            let decoded = String::from_utf8_lossy(&out).replace(['\r', '\n'], " ");
            let trimmed = decoded.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

pub(crate) fn read_annotation_pbtxt_title(
    base_dir: &Path,
    session_id: &str,
) -> Option<(String, bool)> {
    if validate_session_id(session_id).is_err() {
        return None;
    }
    let path = base_dir
        .join("annotations")
        .join(format!("{session_id}.pbtxt"));
    let raw = fs::read(path).ok()?;
    let has_trailing_newline = raw.ends_with(b"\n");
    let title = parse_pbtxt_title(&raw)?;
    Some((title, has_trailing_newline))
}

/// Renames a conversation in `ratatui_session_titles.json`, `annotations/<id>.pbtxt`, and `conversation_summaries.db`.
pub fn rename_session_in_dir(base_dir: &Path, session_id: &str, new_title: &str) -> io::Result<()> {
    validate_session_id(session_id)?;
    let trimmed = new_title.trim();
    if trimmed.is_empty() {
        return Ok(());
    }

    let mut custom_titles = load_custom_session_titles_in_dir(base_dir);
    custom_titles.insert(session_id.to_string(), trimmed.to_string());
    save_custom_session_titles_in_dir(base_dir, &custom_titles)?;

    let mut created = load_created_sessions_in_dir(base_dir);
    if let Some(rec) = created.get_mut(session_id) {
        rec.title = trimmed.to_string();
        let _ = save_created_sessions_in_dir(base_dir, &created);
    }

    let annotations_dir = base_dir.join("annotations");
    fs::create_dir_all(&annotations_dir)?;
    let pbtxt_path = annotations_dir.join(format!("{session_id}.pbtxt"));
    atomic_write_bytes(&pbtxt_path, format_pbtxt_title(trimmed).as_bytes())?;

    let db_path = base_dir.join("conversation_summaries.db");
    if db_path.exists()
        && let Ok(conn) = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
    {
        let _ = conn.execute(
            "UPDATE conversation_summaries SET title = ?1 WHERE conversation_id = ?2",
            params![trimmed, session_id],
        );
    }
    Ok(())
}

/// Renames a conversation in `~/.gemini/antigravity-cli` across `ratatui_session_titles.json`, `.pbtxt`, and SQLite.
pub fn rename_session_in_storage(session_id: &str, new_title: &str) -> io::Result<()> {
    validate_session_id(session_id)?;
    let Some(base_dir) = antigravity_cli_dir() else {
        return Ok(());
    };
    rename_session_in_dir(&base_dir, session_id, new_title)
}

/// Migrates a custom title from a temporary placeholder session ID to the promoted real `agy` conversation ID.
pub fn migrate_custom_session_title_in_dir(
    base_dir: &Path,
    old_id: &str,
    new_id: &str,
    fallback_title: Option<&str>,
) -> Option<String> {
    if validate_session_id(old_id).is_err() || validate_session_id(new_id).is_err() {
        return None;
    }
    let mut custom_titles = load_custom_session_titles_in_dir(base_dir);
    if old_id == new_id {
        let resolved = custom_titles.get(new_id).cloned().or_else(|| {
            fallback_title
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })?;
        let _ = rename_session_in_dir(base_dir, new_id, &resolved);
        return Some(resolved);
    }

    let removed_old = custom_titles.remove(old_id);
    if removed_old.is_some() {
        let _ = save_custom_session_titles_in_dir(base_dir, &custom_titles);
    }
    let resolved = removed_old
        .or_else(|| read_annotation_pbtxt_title(base_dir, old_id).map(|(t, _)| t))
        .or_else(|| {
            fallback_title
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })?;
    let _ = rename_session_in_dir(base_dir, new_id, &resolved);
    Some(resolved)
}

pub fn migrate_custom_session_title_in_storage(
    old_id: &str,
    new_id: &str,
    fallback_title: Option<&str>,
) -> Option<String> {
    let base_dir = antigravity_cli_dir()?;
    migrate_custom_session_title_in_dir(&base_dir, old_id, new_id, fallback_title)
}

/// Permanently deletes a conversation in `base_dir` and records its ID in `deleted_conversations.txt`.
pub fn delete_session_in_dir(base_dir: &Path, session_id: &str) -> io::Result<()> {
    validate_session_id(session_id)?;

    let brain_dir = base_dir.join("brain").join(session_id);
    if brain_dir.is_dir() {
        let _ = fs::remove_dir_all(&brain_dir);
    }
    for rel_file in [
        base_dir
            .join("conversations")
            .join(format!("{session_id}.db")),
        base_dir.join("presence").join(format!("{session_id}.lock")),
        base_dir
            .join("annotations")
            .join(format!("{session_id}.pbtxt")),
    ] {
        if rel_file.is_file() {
            let _ = fs::remove_file(rel_file);
        }
    }

    let mut custom_titles = load_custom_session_titles_in_dir(base_dir);
    if custom_titles.remove(session_id).is_some() {
        let _ = save_custom_session_titles_in_dir(base_dir, &custom_titles);
    }
    let mut created = load_created_sessions_in_dir(base_dir);
    if created.remove(session_id).is_some() {
        let _ = save_created_sessions_in_dir(base_dir, &created);
    }

    let deleted_file = base_dir.join("deleted_conversations.txt");
    let mut deleted_set: BTreeSet<String> = load_deleted_conversation_ids_in_dir(base_dir)
        .into_iter()
        .collect();
    deleted_set.insert(session_id.to_string());
    let mut body = String::new();
    for id in deleted_set {
        body.push_str(&id);
        body.push('\n');
    }
    let _ = atomic_write_bytes(&deleted_file, body.as_bytes());

    let db_path = base_dir.join("conversation_summaries.db");
    if db_path.exists()
        && let Ok(conn) = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
    {
        let _ = conn.execute(
            "DELETE FROM conversation_summaries WHERE conversation_id = ?1",
            params![session_id],
        );
    }
    Ok(())
}

/// Permanently deletes a conversation and records its ID in `deleted_conversations.txt` (matching `agy-chats`).
pub fn delete_session_in_storage(session_id: &str) -> io::Result<()> {
    validate_session_id(session_id)?;
    let Some(base_dir) = antigravity_cli_dir() else {
        return Ok(());
    };
    delete_session_in_dir(&base_dir, session_id)
}

/// Checks whether `~/.gemini/antigravity-cli/conversations/<session_id>.db` already exists on disk.
/// Brand-new placeholder sessions created via `＋ 新增会话` do not have `.db` until the first message is sent.
pub fn has_real_conversation_db(session_id: &str) -> bool {
    if validate_session_id(session_id).is_err() {
        return false;
    }
    antigravity_cli_dir()
        .map(|d| {
            d.join("conversations")
                .join(format!("{session_id}.db"))
                .is_file()
        })
        .unwrap_or(false)
}

/// Returns `true` if `lock_path` currently has an active advisory `flock` held by another process.
pub fn is_lock_file_held(lock_path: &Path) -> bool {
    if !lock_path.is_file() {
        return false;
    }
    let Ok(file) = OpenOptions::new()
        .read(true)
        .write(true)
        .open(lock_path)
        .or_else(|_| File::open(lock_path))
    else {
        return false;
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(_)) => false,
    }
}

/// Checks whether `~/.gemini/antigravity-cli/presence/<session_id>.lock` is actively held by another `agy` process
/// (ignoring warm persistent workers managed by our own `PERSISTENT_AGY_POOL`).
pub fn is_session_locked_by_other_process(session_id: &str) -> bool {
    if validate_session_id(session_id).is_err() {
        return false;
    }
    if has_alive_persistent_agy_worker(session_id) {
        return false;
    }
    let Some(lock_path) =
        antigravity_cli_dir().map(|d| d.join("presence").join(format!("{session_id}.lock")))
    else {
        return false;
    };
    is_lock_file_held(&lock_path)
}

/// Cleans up a temporary `ratatui-anticli` placeholder session in `base_dir` once `agy` creates its real `conversation_id`.
pub fn remove_placeholder_session_in_dir(base_dir: &Path, placeholder_id: &str) {
    if validate_session_id(placeholder_id).is_err() {
        return;
    }
    let brain_dir = base_dir.join("brain").join(placeholder_id);
    if brain_dir.is_dir() {
        let _ = fs::remove_dir_all(brain_dir);
    }
    let pbtxt = base_dir
        .join("annotations")
        .join(format!("{placeholder_id}.pbtxt"));
    if pbtxt.is_file() {
        let _ = fs::remove_file(pbtxt);
    }
    let mut custom_titles = load_custom_session_titles_in_dir(base_dir);
    if custom_titles.remove(placeholder_id).is_some() {
        let _ = save_custom_session_titles_in_dir(base_dir, &custom_titles);
    }
    let mut created = load_created_sessions_in_dir(base_dir);
    if created.remove(placeholder_id).is_some() {
        let _ = save_created_sessions_in_dir(base_dir, &created);
    }
    let db_path = base_dir.join("conversation_summaries.db");
    if db_path.exists()
        && let Ok(conn) = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
    {
        let _ = conn.execute(
            "DELETE FROM conversation_summaries WHERE conversation_id = ?1 AND source = 'ratatui-anticli'",
            params![placeholder_id],
        );
    }
}

/// Cleans up a temporary `ratatui-anticli` placeholder session once `agy` creates its real `conversation_id`.
pub fn remove_placeholder_session_in_storage(placeholder_id: &str) {
    if validate_session_id(placeholder_id).is_err() {
        return;
    }
    let Some(base_dir) = antigravity_cli_dir() else {
        return;
    };
    remove_placeholder_session_in_dir(&base_dir, placeholder_id);
}

/// Loads all main Antigravity conversations ordered by most recently modified.
pub fn load_sessions_from_default_db() -> Vec<SessionItem> {
    let Some(path) = default_db_path() else {
        return fallback_sessions();
    };
    if !path.exists() {
        return fallback_sessions();
    }

    match load_sessions_from_db_with_repairs(&path, !cfg!(test)) {
        Ok(items) if !items.is_empty() => items,
        _ => fallback_sessions(),
    }
}

pub(crate) fn load_deleted_conversation_ids_in_dir(base_dir: &Path) -> HashSet<String> {
    let path = base_dir.join("deleted_conversations.txt");
    let Ok(raw) = fs::read_to_string(path) else {
        return HashSet::new();
    };
    raw.lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn load_sessions_from_db(path: &Path) -> rusqlite::Result<Vec<SessionItem>> {
    load_sessions_from_db_with_repairs(path, true)
}

pub fn load_sessions_from_db_with_repairs(
    path: &Path,
    sync_repairs: bool,
) -> rusqlite::Result<Vec<SessionItem>> {
    let base_dir_opt = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(antigravity_cli_dir);
    let deleted_ids = base_dir_opt
        .as_deref()
        .map(load_deleted_conversation_ids_in_dir)
        .unwrap_or_default();
    let mut custom_titles = base_dir_opt
        .as_deref()
        .map(load_custom_session_titles_in_dir)
        .unwrap_or_default();
    let created_sessions = base_dir_opt
        .as_deref()
        .map(load_created_sessions_in_dir)
        .unwrap_or_default();
    let mut custom_titles_dirty = false;
    let mut pbtxt_repairs: Vec<(String, String)> = Vec::new();
    let mut db_repairs: Vec<(String, String)> = Vec::new();
    let mut meta_repairs: Vec<(String, i64, String)> = Vec::new();
    let mut missing_created_inserts: Vec<(String, CreatedSessionRecord)> = Vec::new();

    let mut sessions = {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;

        let mut stmt = conn.prepare(
            "SELECT
                conversation_id,
                CASE WHEN trim(title) = '' THEN substr(conversation_id, 1, 8) ELSE title END,
                preview,
                workspace_uris,
                strftime('%Y-%m-%d %H:%M:%S', last_modified_time, 'localtime'),
                COALESCE(source, ''),
                COALESCE(step_count, 0),
                COALESCE(last_modified_time, '')
             FROM conversation_summaries
             WHERE (nesting_depth = 0 OR nesting_depth IS NULL)
               AND (parent_conversation_id = '' OR parent_conversation_id IS NULL)
               AND (agent_name = '' OR agent_name IS NULL)
             ORDER BY last_modified_time DESC",
        )?;

        let rows = stmt.query_map([], |row| {
            let raw_uris: String = row.get(3)?;
            let source: String = row.get(5)?;
            let step_count: i64 = row.get(6)?;
            let raw_last_mod: String = row.get(7)?;
            Ok((
                SessionItem {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    preview: row.get(2)?,
                    workspace: parse_workspace_uris(&raw_uris),
                    updated_at: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                },
                source,
                step_count,
                raw_last_mod,
            ))
        })?;

        let mut loaded = Vec::new();
        for row in rows {
            let (mut item, source, step_count, raw_last_mod) = row?;
            if deleted_ids.contains(&item.id)
                || item.workspace.contains("ratatui-anticli-companion")
                || item.workspace.contains("ratatui-anticli-btw")
            {
                continue;
            }
            let transcript_info = base_dir_opt
                .as_deref()
                .and_then(|b| inspect_transcript_fallback(b, &item.id));
            let has_persisted_session = step_count > 0
                || source == "ratatui-anticli"
                || transcript_info.is_some()
                || custom_titles.contains_key(&item.id)
                || created_sessions.contains_key(&item.id);
            if !has_persisted_session {
                continue;
            }

            if item.updated_at.is_empty()
                || item.updated_at.starts_with("0001-01-01")
                || raw_last_mod.starts_with("0001-01-01")
            {
                if let Some((_, local_dt, _)) = &transcript_info {
                    item.updated_at = local_dt.clone();
                } else if let Some(rec) = created_sessions.get(&item.id) {
                    item.updated_at = rec.created_at.clone();
                } else {
                    item.updated_at = now_local_datetime_str();
                }
            }
            if step_count <= 0
                && let Some((line_cnt, _, raw_db_dt)) = &transcript_info
            {
                meta_repairs.push((item.id.clone(), *line_cnt as i64, raw_db_dt.clone()));
            }

            let db_title = item.title.clone();
            let effective_title = if let Some(saved_title) = custom_titles.get(&item.id).cloned() {
                if let Some(base_dir) = base_dir_opt.as_deref() {
                    let needs_pbtxt_repair = match read_annotation_pbtxt_title(base_dir, &item.id) {
                        Some((pb_title, _)) => pb_title != saved_title,
                        None => true,
                    };
                    if needs_pbtxt_repair {
                        pbtxt_repairs.push((item.id.clone(), saved_title.clone()));
                    }
                }
                saved_title
            } else if let Some(base_dir) = base_dir_opt.as_deref()
                && let Some((pbtxt_title, has_trailing_nl)) =
                    read_annotation_pbtxt_title(base_dir, &item.id)
            {
                if has_trailing_nl && source != "ratatui-anticli" {
                    custom_titles.insert(item.id.clone(), pbtxt_title.clone());
                    custom_titles_dirty = true;
                }
                pbtxt_title
            } else {
                db_title.clone()
            };

            if effective_title != db_title {
                db_repairs.push((item.id.clone(), effective_title.clone()));
            }
            item.title = effective_title;
            loaded.push(item);
        }
        loaded
    };

    for (cid, rec) in &created_sessions {
        if deleted_ids.contains(cid) || sessions.iter().any(|s| &s.id == cid) {
            continue;
        }
        let title = custom_titles
            .get(cid)
            .cloned()
            .unwrap_or_else(|| rec.title.clone());
        let updated_at = base_dir_opt
            .as_deref()
            .and_then(|b| inspect_transcript_fallback(b, cid))
            .map(|(_, dt, _)| dt)
            .unwrap_or_else(|| rec.created_at.clone());
        sessions.push(SessionItem {
            id: cid.clone(),
            title: title.clone(),
            preview: String::new(),
            workspace: rec.workspace.clone(),
            updated_at,
        });
        missing_created_inserts.push((
            cid.clone(),
            CreatedSessionRecord {
                workspace: rec.workspace.clone(),
                title,
                created_at: rec.created_at.clone(),
            },
        ));
    }

    sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));

    if sync_repairs && let Some(base_dir) = base_dir_opt.as_deref() {
        if custom_titles_dirty {
            let _ = save_custom_session_titles_in_dir(base_dir, &custom_titles);
        }
        if !pbtxt_repairs.is_empty() {
            let annotations_dir = base_dir.join("annotations");
            if fs::create_dir_all(&annotations_dir).is_ok() {
                for (sid, title) in &pbtxt_repairs {
                    if validate_session_id(sid).is_ok() {
                        let pbtxt_path = annotations_dir.join(format!("{sid}.pbtxt"));
                        let _ =
                            atomic_write_bytes(&pbtxt_path, format_pbtxt_title(title).as_bytes());
                    }
                }
            }
        }
        if (!db_repairs.is_empty()
            || !meta_repairs.is_empty()
            || !missing_created_inserts.is_empty())
            && path.exists()
            && let Ok(rw_conn) = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
        {
            if let Ok(mut update_stmt) = rw_conn
                .prepare("UPDATE conversation_summaries SET title = ?1 WHERE conversation_id = ?2")
            {
                for (sid, title) in &db_repairs {
                    let _ = update_stmt.execute(params![title, sid]);
                }
            }
            if let Ok(mut meta_stmt) = rw_conn.prepare(
                "UPDATE conversation_summaries SET step_count = ?1, last_modified_time = ?2
                 WHERE conversation_id = ?3 AND step_count <= 0",
            ) {
                for (sid, steps, db_ts) in &meta_repairs {
                    let _ = meta_stmt.execute(params![steps, db_ts, sid]);
                }
            }
            if !missing_created_inserts.is_empty() {
                let app_dir = base_dir.to_string_lossy().into_owned();
                if let Ok(mut ins_stmt) = rw_conn.prepare(
                    "INSERT OR IGNORE INTO conversation_summaries (
                        conversation_id, title, preview, step_count,
                        last_modified_time, workspace_uris, status, source,
                        project_id, agent_name, parent_conversation_id, nesting_depth,
                        battle_id, winning_conversation_id, not_fully_idle, killed,
                        last_user_input_time, last_user_input_step_index, app_data_dir, group_id
                     ) VALUES (
                        ?1, ?2, '', 0,
                        strftime('%Y-%m-%d %H:%M:%f+00:00', 'now'), ?3, 'DONE', 'ratatui-anticli',
                        '', '', '', 0,
                        '', '', 0, 0,
                        strftime('%Y-%m-%d %H:%M:%f+00:00', 'now'), -1, ?4, ''
                     )",
                ) {
                    for (cid, rec) in &missing_created_inserts {
                        let ws_uris = encode_workspace_uris_json(&rec.workspace);
                        let _ = ins_stmt.execute(params![cid, rec.title, ws_uris, app_dir]);
                    }
                }
            }
        }
    }

    Ok(group_sessions_by_workspace(sessions))
}

pub(crate) fn fallback_sessions() -> Vec<SessionItem> {
    vec![SessionItem {
        id: "8e2c104e-1108-4994-87ab-e31dbcf96df2".into(),
        title: "ratatui的antigravity项目".into(),
        preview: "本地示例会话（未检测到会话数据库）".into(),
        workspace: "/mnt/mydata/Antigravity".into(),
        updated_at: "刚刚".into(),
    }]
}
