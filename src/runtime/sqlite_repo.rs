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

const INSERT_SUMMARY_COLS: &str = "(conversation_id, title, preview, step_count, last_modified_time, workspace_uris, status, source, project_id, agent_name, parent_conversation_id, nesting_depth, battle_id, winning_conversation_id, not_fully_idle, killed, last_user_input_time, last_user_input_step_index, app_data_dir, group_id) VALUES (?1, ?2, '', 0, strftime('%Y-%m-%d %H:%M:%f+00:00', 'now'), ?3, 'DONE', 'ratatui-anticli', '', '', '', 0, '', '', 0, 0, strftime('%Y-%m-%d %H:%M:%f+00:00', 'now'), -1, ?4, '')";

fn open_rw_db(db_path: &Path) -> Option<Connection> {
    db_path.exists().then(|| {
        Connection::open_with_flags(
            db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .ok()
    })?
}

fn purge_session_maps(base_dir: &Path, session_id: &str) {
    let mut titles = load_custom_session_titles_in_dir(base_dir);
    if titles.remove(session_id).is_some() {
        let _ = save_custom_session_titles_in_dir(base_dir, &titles);
    }
    let mut created = load_created_sessions_in_dir(base_dir);
    if created.remove(session_id).is_some() {
        let _ = save_created_sessions_in_dir(base_dir, &created);
    }
}

pub fn default_db_path() -> Option<PathBuf> {
    antigravity_cli_dir().map(|dir| dir.join("conversation_summaries.db"))
}

pub fn generate_session_uuid() -> String {
    if let Ok(raw) = fs::read_to_string("/proc/sys/kernel/random/uuid")
        && raw.trim().len() == 36
    {
        return raw.trim().to_string();
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(1);
    let m = nanos ^ ((std::process::id() as u128) << 48);
    format!(
        "{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
        (m >> 96) as u32,
        ((m >> 80) & 0xffff) as u16,
        ((m >> 68) & 0x0fff) as u16,
        ((m >> 56) & 0x0fff) as u16,
        (m & 0xffff_ffff_ffff) as u64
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
    let mut count = 0usize;
    let mut last_iso = String::new();
    for line in BufReader::new(File::open(&path).ok()?)
        .lines()
        .map_while(Result::ok)
    {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        count += 1;
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(t)
            && let Some(ts) = v
                .get("created_at")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            last_iso = ts.to_string();
        }
    }
    if count == 0 {
        return None;
    }
    let raw_iso = if !last_iso.is_empty() {
        last_iso
    } else if let Ok(dur) = meta
        .modified()
        .and_then(|m| m.duration_since(UNIX_EPOCH).map_err(io::Error::other))
    {
        let secs = dur.as_secs() as i64;
        let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
        let tod = secs.rem_euclid(86_400);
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
    let _ = fs::create_dir_all(
        base_dir
            .join("brain")
            .join(&session_id)
            .join(".system_generated/logs"),
    );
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

    if let Some(conn) = open_rw_db(&base_dir.join("conversation_summaries.db")) {
        let ws_uris = encode_workspace_uris_json(workspace);
        let app_dir = base_dir.to_string_lossy().into_owned();
        let sql = format!("INSERT OR REPLACE INTO conversation_summaries {INSERT_SUMMARY_COLS}");
        let _ = conn.execute(&sql, params![session_id, title, ws_uris, app_dir]);
    }
    Ok(item)
}

#[cfg_attr(test, allow(dead_code))]
pub fn create_session_in_storage(workspace: &str, title: &str) -> io::Result<SessionItem> {
    if let Some(base_dir) = antigravity_cli_dir() {
        return create_session_in_dir(&base_dir, workspace, title);
    }
    let id = generate_session_uuid();
    validate_session_id(&id)?;
    Ok(SessionItem {
        id,
        title: title.to_string(),
        preview: String::new(),
        workspace: workspace.to_string(),
        updated_at: now_local_datetime_str(),
    })
}

pub(crate) fn format_pbtxt_title(new_title: &str) -> String {
    let escaped = new_title
        .replace(['\r', '\n'], " ")
        .trim()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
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

pub fn parse_pbtxt_title(raw: &[u8]) -> Option<String> {
    for raw_line in raw.split(|&b| b == b'\n') {
        let line = trim_ascii_start_bytes(raw_line.strip_suffix(b"\r").unwrap_or(raw_line));
        if line.is_empty() || line.starts_with(b"#") {
            continue;
        }
        let Some(ak) = line.strip_prefix(b"title") else {
            continue;
        };
        if ak
            .first()
            .is_some_and(|&b| !matches!(b, b' ' | b'\t' | b':'))
        {
            continue;
        }
        let Some(ac) = trim_ascii_start_bytes(ak).strip_prefix(b":") else {
            continue;
        };
        let mut cursor = trim_ascii_start_bytes(ac);
        let (mut out, mut parsed_any) = (Vec::new(), false);
        while let Some(&quote) = cursor.first() {
            if quote != b'"' && quote != b'\'' {
                break;
            }
            parsed_any = true;
            let (mut i, mut closed) = (1usize, false);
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
                    let simple = match esc {
                        b'a' => Some(0x07),
                        b'b' => Some(0x08),
                        b'f' => Some(0x0c),
                        b'n' => Some(b'\n'),
                        b'r' => Some(b'\r'),
                        b't' => Some(b'\t'),
                        b'v' => Some(0x0b),
                        b'\\' | b'"' | b'\'' | b'?' => Some(esc),
                        _ => None,
                    };
                    if let Some(b) = simple {
                        out.push(b);
                        i += 1;
                    } else {
                        match esc {
                            b'x' | b'X' => {
                                let (mut val, mut n) = (0u8, 0usize);
                                while n < 2
                                    && i + 1 + n < cursor.len()
                                    && let Some(d) = (cursor[i + 1 + n] as char).to_digit(16)
                                {
                                    val = val * 16 + d as u8;
                                    n += 1;
                                }
                                out.push(if n > 0 { val } else { esc });
                                i += 1 + n;
                            }
                            b'u' | b'U' => {
                                let exp = if esc == b'u' { 4 } else { 8 };
                                if i + exp < cursor.len()
                                    && let Ok(hex) =
                                        std::str::from_utf8(&cursor[i + 1..i + 1 + exp])
                                    && let Ok(cp) = u32::from_str_radix(hex, 16)
                                    && let Some(ch) = char::from_u32(cp)
                                {
                                    let mut buf = [0u8; 4];
                                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                                    i += 1 + exp;
                                } else {
                                    out.push(esc);
                                    i += 1;
                                }
                            }
                            b'0'..=b'7' => {
                                let (mut val, mut n) = (0u16, 0usize);
                                while n < 3
                                    && i + n < cursor.len()
                                    && (b'0'..=b'7').contains(&cursor[i + n])
                                {
                                    val = val * 8 + u16::from(cursor[i + n] - b'0');
                                    n += 1;
                                }
                                out.push((val & 0xff) as u8);
                                i += n;
                            }
                            other => {
                                out.push(other);
                                i += 1;
                            }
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
        if parsed_any {
            let decoded = String::from_utf8_lossy(&out).replace(['\r', '\n'], " ");
            if !decoded.trim().is_empty() {
                return Some(decoded.trim().to_string());
            }
        }
    }
    None
}

pub(crate) fn read_annotation_pbtxt_title(
    base_dir: &Path,
    session_id: &str,
) -> Option<(String, bool)> {
    validate_session_id(session_id).ok()?;
    let raw = fs::read(
        base_dir
            .join("annotations")
            .join(format!("{session_id}.pbtxt")),
    )
    .ok()?;
    Some((parse_pbtxt_title(&raw)?, raw.ends_with(b"\n")))
}

pub fn rename_session_in_dir(base_dir: &Path, session_id: &str, new_title: &str) -> io::Result<()> {
    validate_session_id(session_id)?;
    let trimmed = new_title.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let mut custom = load_custom_session_titles_in_dir(base_dir);
    custom.insert(session_id.to_string(), trimmed.to_string());
    save_custom_session_titles_in_dir(base_dir, &custom)?;

    let mut created = load_created_sessions_in_dir(base_dir);
    if let Some(rec) = created.get_mut(session_id) {
        rec.title = trimmed.to_string();
        let _ = save_created_sessions_in_dir(base_dir, &created);
    }

    let ann_dir = base_dir.join("annotations");
    fs::create_dir_all(&ann_dir)?;
    atomic_write_bytes(
        &ann_dir.join(format!("{session_id}.pbtxt")),
        format_pbtxt_title(trimmed).as_bytes(),
    )?;

    if let Some(conn) = open_rw_db(&base_dir.join("conversation_summaries.db")) {
        let _ = conn.execute(
            "UPDATE conversation_summaries SET title = ?1 WHERE conversation_id = ?2",
            params![trimmed, session_id],
        );
    }
    Ok(())
}

#[cfg_attr(test, allow(dead_code))]
pub fn rename_session_in_storage(session_id: &str, new_title: &str) -> io::Result<()> {
    validate_session_id(session_id)?;
    antigravity_cli_dir().map_or(Ok(()), |d| rename_session_in_dir(&d, session_id, new_title))
}

pub fn migrate_custom_session_title_in_dir(
    base_dir: &Path,
    old_id: &str,
    new_id: &str,
    fallback_title: Option<&str>,
) -> Option<String> {
    if validate_session_id(old_id).is_err() || validate_session_id(new_id).is_err() {
        return None;
    }
    let fb = || {
        fallback_title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let mut custom = load_custom_session_titles_in_dir(base_dir);
    let resolved = if old_id == new_id {
        custom.get(new_id).cloned().or_else(fb)?
    } else {
        let removed = custom.remove(old_id);
        if removed.is_some() {
            let _ = save_custom_session_titles_in_dir(base_dir, &custom);
        }
        removed
            .or_else(|| read_annotation_pbtxt_title(base_dir, old_id).map(|(t, _)| t))
            .or_else(fb)?
    };
    let _ = rename_session_in_dir(base_dir, new_id, &resolved);
    Some(resolved)
}

pub fn migrate_custom_session_title_in_storage(
    old_id: &str,
    new_id: &str,
    fallback_title: Option<&str>,
) -> Option<String> {
    migrate_custom_session_title_in_dir(&antigravity_cli_dir()?, old_id, new_id, fallback_title)
}

fn remove_session_local_artifacts(base_dir: &Path, session_id: &str, extra_files: bool) {
    let _ = fs::remove_dir_all(base_dir.join("brain").join(session_id));
    let _ = fs::remove_file(
        base_dir
            .join("annotations")
            .join(format!("{session_id}.pbtxt")),
    );
    if extra_files {
        let _ = fs::remove_file(
            base_dir
                .join("conversations")
                .join(format!("{session_id}.db")),
        );
        let _ = fs::remove_file(base_dir.join("presence").join(format!("{session_id}.lock")));
    }
    purge_session_maps(base_dir, session_id);
}

pub fn delete_session_in_dir(base_dir: &Path, session_id: &str) -> io::Result<()> {
    validate_session_id(session_id)?;
    remove_session_local_artifacts(base_dir, session_id, true);
    let mut deleted: BTreeSet<String> = load_deleted_conversation_ids_in_dir(base_dir)
        .into_iter()
        .collect();
    deleted.insert(session_id.to_string());
    let body: String = deleted.into_iter().map(|id| format!("{id}\n")).collect();
    let _ = atomic_write_bytes(&base_dir.join("deleted_conversations.txt"), body.as_bytes());
    if let Some(conn) = open_rw_db(&base_dir.join("conversation_summaries.db")) {
        let _ = conn.execute(
            "DELETE FROM conversation_summaries WHERE conversation_id = ?1",
            params![session_id],
        );
    }
    Ok(())
}

pub fn delete_session_in_storage(session_id: &str) -> io::Result<()> {
    validate_session_id(session_id)?;
    antigravity_cli_dir().map_or(Ok(()), |d| delete_session_in_dir(&d, session_id))
}

pub fn has_real_conversation_db(session_id: &str) -> bool {
    validate_session_id(session_id).is_ok()
        && antigravity_cli_dir().is_some_and(|d| {
            d.join("conversations")
                .join(format!("{session_id}.db"))
                .is_file()
        })
}

pub fn is_lock_file_held(lock_path: &Path) -> bool {
    let Some(file) = lock_path
        .is_file()
        .then(|| {
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(lock_path)
                .or_else(|_| File::open(lock_path))
        })
        .and_then(Result::ok)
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

pub fn is_session_locked_by_other_process(session_id: &str) -> bool {
    validate_session_id(session_id).is_ok()
        && !has_alive_persistent_agy_worker(session_id)
        && antigravity_cli_dir().is_some_and(|d| {
            is_lock_file_held(&d.join("presence").join(format!("{session_id}.lock")))
        })
}

pub fn remove_placeholder_session_in_dir(base_dir: &Path, placeholder_id: &str) {
    if validate_session_id(placeholder_id).is_err() {
        return;
    }
    remove_session_local_artifacts(base_dir, placeholder_id, false);
    if let Some(conn) = open_rw_db(&base_dir.join("conversation_summaries.db")) {
        let _ = conn.execute(
            "DELETE FROM conversation_summaries WHERE conversation_id = ?1 AND source = 'ratatui-anticli'",
            params![placeholder_id],
        );
    }
}

pub fn remove_placeholder_session_in_storage(placeholder_id: &str) {
    if validate_session_id(placeholder_id).is_ok()
        && let Some(d) = antigravity_cli_dir()
    {
        remove_placeholder_session_in_dir(&d, placeholder_id);
    }
}

pub fn load_sessions_from_default_db() -> Vec<SessionItem> {
    default_db_path()
        .filter(|p| p.exists())
        .and_then(|p| load_sessions_from_db_with_repairs(&p, !cfg!(test)).ok())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(fallback_sessions)
}

pub(crate) fn load_deleted_conversation_ids_in_dir(base_dir: &Path) -> HashSet<String> {
    fs::read_to_string(base_dir.join("deleted_conversations.txt"))
        .map(|raw| {
            raw.lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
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
    let segment_secondary_to_logical = base_dir_opt
        .as_deref()
        .map(|d| {
            crate::runtime::json_store::SESSION_SEGMENTS_STORE
                .read_from_path(&crate::runtime::json_store::SESSION_SEGMENTS_STORE.path_in_dir(d))
                .secondary_backend_to_logical()
        })
        .unwrap_or_default();
    let mut secondary_latest_updated: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut custom_titles_dirty = false;
    let (mut pbtxt_repairs, mut db_repairs, mut meta_repairs, mut missing_created) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());

    let mut sessions = {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let mut stmt = conn.prepare(
            "SELECT conversation_id, CASE WHEN trim(title) = '' THEN substr(conversation_id, 1, 8) ELSE title END, preview, workspace_uris, strftime('%Y-%m-%d %H:%M:%S', last_modified_time, 'localtime'), COALESCE(source, ''), COALESCE(step_count, 0), COALESCE(last_modified_time, '') FROM conversation_summaries WHERE (nesting_depth = 0 OR nesting_depth IS NULL) AND (parent_conversation_id = '' OR parent_conversation_id IS NULL) AND (agent_name = '' OR agent_name IS NULL) ORDER BY last_modified_time DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                SessionItem {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    preview: row.get(2)?,
                    workspace: parse_workspace_uris(&row.get::<_, String>(3)?),
                    updated_at: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                },
                row.get::<_, String>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, String>(7)?,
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
            if let Some(logical_owner) = segment_secondary_to_logical.get(&item.id) {
                let dt = if item.updated_at.is_empty() || item.updated_at.starts_with("0001-01-01")
                {
                    base_dir_opt
                        .as_deref()
                        .and_then(|b| inspect_transcript_fallback(b, &item.id))
                        .map(|(_, d, _)| d)
                        .unwrap_or_default()
                } else {
                    item.updated_at.clone()
                };
                if !dt.is_empty() {
                    let entry = secondary_latest_updated
                        .entry(logical_owner.clone())
                        .or_default();
                    if dt > *entry {
                        *entry = dt;
                    }
                }
                continue;
            }
            let tinfo = base_dir_opt
                .as_deref()
                .and_then(|b| inspect_transcript_fallback(b, &item.id));
            if !(step_count > 0
                || source == "ratatui-anticli"
                || tinfo.is_some()
                || custom_titles.contains_key(&item.id)
                || created_sessions.contains_key(&item.id))
            {
                continue;
            }
            if item.updated_at.is_empty()
                || item.updated_at.starts_with("0001-01-01")
                || raw_last_mod.starts_with("0001-01-01")
            {
                item.updated_at = tinfo
                    .as_ref()
                    .map(|(_, dt, _)| dt.clone())
                    .or_else(|| created_sessions.get(&item.id).map(|r| r.created_at.clone()))
                    .unwrap_or_else(now_local_datetime_str);
            }
            if step_count <= 0
                && let Some((cnt, _, raw_db_dt)) = &tinfo
            {
                meta_repairs.push((item.id.clone(), *cnt as i64, raw_db_dt.clone()));
            }
            let db_title = item.title.clone();
            let eff_title = if let Some(saved) = custom_titles.get(&item.id).cloned() {
                if let Some(bd) = base_dir_opt.as_deref()
                    && read_annotation_pbtxt_title(bd, &item.id).is_none_or(|(t, _)| t != saved)
                {
                    pbtxt_repairs.push((item.id.clone(), saved.clone()));
                }
                saved
            } else if let Some(bd) = base_dir_opt.as_deref()
                && let Some((pt, nl)) = read_annotation_pbtxt_title(bd, &item.id)
            {
                if nl && source != "ratatui-anticli" {
                    custom_titles.insert(item.id.clone(), pt.clone());
                    custom_titles_dirty = true;
                }
                pt
            } else {
                db_title.clone()
            };
            if eff_title != db_title {
                db_repairs.push((item.id.clone(), eff_title.clone()));
            }
            item.title = eff_title;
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
        missing_created.push((
            cid.clone(),
            CreatedSessionRecord {
                workspace: rec.workspace.clone(),
                title,
                created_at: rec.created_at.clone(),
            },
        ));
    }
    for s in &mut sessions {
        if let Some(seg_dt) = secondary_latest_updated.get(&s.id)
            && *seg_dt > s.updated_at
        {
            s.updated_at = seg_dt.clone();
        }
    }
    sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));

    if sync_repairs && let Some(base_dir) = base_dir_opt.as_deref() {
        if custom_titles_dirty {
            let _ = save_custom_session_titles_in_dir(base_dir, &custom_titles);
        }
        if !pbtxt_repairs.is_empty() && fs::create_dir_all(base_dir.join("annotations")).is_ok() {
            for (sid, title) in &pbtxt_repairs {
                if validate_session_id(sid).is_ok() {
                    let _ = atomic_write_bytes(
                        &base_dir.join("annotations").join(format!("{sid}.pbtxt")),
                        format_pbtxt_title(title).as_bytes(),
                    );
                }
            }
        }
        if (!db_repairs.is_empty() || !meta_repairs.is_empty() || !missing_created.is_empty())
            && let Some(rw) = open_rw_db(path)
        {
            if let Ok(mut s) = rw
                .prepare("UPDATE conversation_summaries SET title = ?1 WHERE conversation_id = ?2")
            {
                for (sid, t) in &db_repairs {
                    let _ = s.execute(params![t, sid]);
                }
            }
            if let Ok(mut s) = rw.prepare("UPDATE conversation_summaries SET step_count = ?1, last_modified_time = ?2 WHERE conversation_id = ?3 AND step_count <= 0") {
                for (sid, steps, ts) in &meta_repairs {
                    let _ = s.execute(params![steps, ts, sid]);
                }
            }
            if !missing_created.is_empty() {
                let app_dir = base_dir.to_string_lossy().into_owned();
                let sql =
                    format!("INSERT OR IGNORE INTO conversation_summaries {INSERT_SUMMARY_COLS}");
                if let Ok(mut s) = rw.prepare(&sql) {
                    for (cid, rec) in &missing_created {
                        let _ = s.execute(params![
                            cid,
                            rec.title,
                            encode_workspace_uris_json(&rec.workspace),
                            app_dir
                        ]);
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
