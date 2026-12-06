pub mod agy_pool;
pub mod ask_bridge;
pub mod host_ipc;
pub mod json_store;
pub mod sqlite_repo;
pub mod transcript_tail;
pub mod workspace_scan;

#[allow(unused_imports)]
pub use agy_pool::*;
#[allow(unused_imports)]
pub use ask_bridge::*;
#[allow(unused_imports)]
pub use host_ipc::*;
#[allow(unused_imports)]
pub use json_store::*;
#[allow(unused_imports)]
pub use sqlite_repo::*;
#[allow(unused_imports)]
pub use transcript_tail::*;
#[allow(unused_imports)]
pub use workspace_scan::*;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub fn antigravity_cli_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".gemini").join("antigravity-cli"))
}

/// Resolves `~/.gemini/config`, the machine-local Antigravity customization root.
pub fn antigravity_config_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".gemini").join("config"))
}

/// Default starter template written when `~/.gemini/config/HUMAN.md` is created.
pub const HUMAN_PROFILE_TEMPLATE: &str = "# About Me (个人档案 / HUMAN.md)\n\n\
> 用于记录关于你的个人背景、常用习惯与偏好。在任意会话中可通过 `@~/.gemini/config/HUMAN.md` 引用；\
若希望所有新会话自动加载，可在 `~/.gemini/config/GEMINI.md` 中添加 `@[About Me](~/.gemini/config/HUMAN.md)`。\n\n\
## 基本信息\n- 称呼：\n- 职业 / 主要领域：\n\n\
## 沟通与输出偏好\n- 语言：简体中文\n\n\
## 当前关注的项目与目标\n- \n";

/// Default starter template written when `~/.gemini/config/GEMINI.md` is created.
pub const GLOBAL_RULES_TEMPLATE: &str = "# Global Agent Rules\n\n";

/// Ensures `HUMAN.md` exists inside `config_dir` with a starter template if absent.
pub fn ensure_human_profile_in_dir(config_dir: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(config_dir)?;
    let path = config_dir.join("HUMAN.md");
    if !path.exists() {
        atomic_write_bytes(&path, HUMAN_PROFILE_TEMPLATE.as_bytes())?;
    }
    Ok(path)
}

/// Ensures `GEMINI.md` exists inside `config_dir` if absent and returns its path.
pub fn ensure_global_rules_in_dir(config_dir: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(config_dir)?;
    let path = config_dir.join("GEMINI.md");
    if !path.exists() {
        atomic_write_bytes(&path, GLOBAL_RULES_TEMPLATE.as_bytes())?;
    }
    Ok(path)
}

/// Ensures `skills/` directory exists inside `config_dir` and returns its path.
pub fn ensure_global_skills_dir_in_dir(config_dir: &Path) -> io::Result<PathBuf> {
    let dir = config_dir.join("skills");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::MessageRole;
    use crate::domain::*;
    use rusqlite::{Connection, params};
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::fs::OpenOptions;
    use std::io::{BufRead, BufReader, Write};
    use std::process::Command;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    #[test]
    fn loads_real_db_when_present_or_falls_back() {
        let items = load_sessions_from_default_db();
        assert!(!items.is_empty());
    }

    #[test]
    fn extracts_user_request_and_model_selection() {
        let raw_38 = "<USER_REQUEST>\n测试消息\n</USER_REQUEST>\n<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to Gemini 3.8 Flash (High). No need\n</USER_SETTINGS_CHANGE>";
        assert_eq!(extract_user_request(raw_38), "测试消息");
        assert_eq!(
            extract_model_selection(raw_38).as_deref(),
            Some("Gemini 3.8 Flash (High)")
        );

        let raw_4 = "<USER_REQUEST>\n切换\n</USER_REQUEST>\n<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from Gemini 3.8 Flash (High) to Gemini 4 Hydrogen (High). No need\n</USER_SETTINGS_CHANGE>";
        assert_eq!(
            extract_model_selection(raw_4).as_deref(),
            Some("Gemini 4 Hydrogen (High)")
        );

        // Raw source code mentioning the marker outside <USER_SETTINGS_CHANGE> must NOT match
        let code_snippet =
            r#"let marker = "Model Selection` from "; let rest = s.split(" to ", 1)[1];"#;
        assert_eq!(extract_model_selection(code_snippet), None);
    }

    #[test]
    fn decodes_percent_encoded_workspace_uris() {
        let raw1 = r#"["file:///workspace/%E7%A4%BA%E4%BE%8B%E9%A1%B9%E7%9B%AE"]"#;
        assert_eq!(parse_workspace_uris(raw1), "/workspace/示例项目");

        let raw2 = r#"["file:///workspace/%E5%9B%BE%E5%BD%A2%E5%BC%95%E6%93%8E"]"#;
        assert_eq!(parse_workspace_uris(raw2), "/workspace/图形引擎");
        // Round-trip encode -> decode
        let encoded = encode_workspace_uris_json("/workspace/图形引擎");
        assert_eq!(parse_workspace_uris(&encoded), "/workspace/图形引擎");
    }

    #[test]
    fn model_catalog_groups_multi_tiers_and_resolves_selection() {
        let catalog = build_model_catalog("Gemini 4 Carbon (High)", "Gemini 4 Carbon (Medium)");
        let (fam_idx, tier_indices) = init_picker_selection(&catalog, "Gemini 4 Carbon (High)");
        assert_eq!(catalog[fam_idx].family, "Gemini 4 Carbon");
        assert!(catalog[fam_idx].has_multi_tiers);
        assert_eq!(
            catalog[fam_idx].compose_name(tier_indices[fam_idx]),
            "Gemini 4 Carbon (High)"
        );

        let gpt_oss = catalog
            .iter()
            .find(|c| c.family == "GPT-OSS 120B")
            .expect("GPT-OSS 120B present");
        assert!(!gpt_oss.has_multi_tiers);
        assert_eq!(gpt_oss.compose_name(0), "GPT-OSS 120B (Medium)");
        assert_eq!(
            model_display_to_agy_slug("Gemini 4 Hydrogen (XHigh)").as_deref(),
            Some("gemini-4-hydrogen-xhigh")
        );
        assert_eq!(
            model_display_to_agy_slug("GPT-OSS 120B (Medium)").as_deref(),
            Some("gpt-oss-120b-medium")
        );
    }

    #[test]
    fn formats_iso_timestamps_with_local_date_and_time() {
        let cst = 8 * 3600;
        assert_eq!(
            format_iso_with_offset("2026-11-13T01:19:11Z", cst),
            "2026-11-13 09:19:11"
        );
        // Crosses UTC midnight cleanly into next local date
        assert_eq!(
            format_iso_with_offset("2026-11-12T18:30:05.987654Z", cst),
            "2026-11-13 02:30:05"
        );
        // Preserves explicit +08:00 local wall clock
        assert_eq!(
            format_iso_with_offset("2026-11-13T20:06:29+08:00", cst),
            "2026-11-13 20:06:29"
        );
        let now_s = now_local_datetime_str();
        assert_eq!(
            now_s.len(),
            19,
            "YYYY-MM-DD HH:MM:SS should be 19 chars: {now_s}"
        );
    }

    #[test]
    fn orchestrator_maps_to_underlying_model_quota_and_formats_token_speed() {
        let json = r#"{
            "quota": {
                "gemini-5h": {"remaining_fraction": 0.942, "reset_in_seconds": 7200},
                "gemini-weekly": {"remaining_fraction": 0.983, "reset_in_seconds": 86400},
                "3p-5h": {"remaining_fraction": 1.0, "reset_in_seconds": 3600},
                "3p-weekly": {"remaining_fraction": 1.0, "reset_in_seconds": 172800}
            }
        }"#;
        let q = parse_quota_from_json_str(json);

        // Orchestrator (Carbon) & (Argon) map to the underlying Gemini quota pool (94.2% / 98.3%), NOT untouched 100.0%
        assert!(uses_gemini_quota("Orchestrator (Carbon)"));
        assert!(uses_gemini_quota("Orchestrator (Argon)"));
        assert_eq!(q.format_5h("Orchestrator (Carbon)", false), "94.2%");
        assert_eq!(q.format_weekly("Orchestrator (Argon)", false), "98.3%");
        assert_eq!(q.format_5h("Orchestrator (Carbon)", true), "94.2%(2h)");
        assert_eq!(q.format_weekly("Orchestrator (Argon)", true), "98.3%(1d)");

        let json_with_reset_time = r#"{
            "quota": {
                "gemini-5h": {"remaining_fraction": 0.99, "reset_time": "2099-01-01T00:00:00Z", "reset_in_seconds": 120},
                "gemini-weekly": {"remaining_fraction": 0.85, "reset_time": "2099-01-02T00:00:00Z", "reset_in_seconds": 86400}
            }
        }"#;
        let q_live = parse_quota_from_json_str(json_with_reset_time);
        assert!(
            q_live
                .gemini_5h
                .as_ref()
                .and_then(|b| b.effective_reset_secs())
                .is_some_and(|s| s > 86_400 * 365)
        );

        // Claude / GPT-OSS (including hypothetical Orchestrator wrapper) map to 3p pool (100.0%)
        assert!(!uses_gemini_quota("Claude Opus 5.5 (High)"));
        assert!(!uses_gemini_quota("GPT-OSS 120B (Medium)"));
        assert!(!uses_gemini_quota("Orchestrator (Claude Opus 5.5)"));
        assert_eq!(q.format_5h("Claude Opus 5.5 (High)", false), "100.0%");

        // Token speed formatting never emits capitalized "Token"
        for sample in [None, Some(0.0), Some(8.46), Some(58.2), Some(1240.0)] {
            let s = format_token_speed(sample);
            assert!(s.contains("tok/s"), "expected tok/s unit, got {s}");
            assert!(!s.contains("Token"), "must never emit 'Token': {s}");
        }
        assert_eq!(format_token_speed(Some(58.2)), "58 tok/s");
        assert_eq!(format_token_speed(Some(1240.0)), "1.2k tok/s");
        assert_eq!(format_token_speed(None), "-- tok/s");
    }

    #[test]
    fn rename_artifact_on_disk_validates_and_renames() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_anticli_artifact_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&base).expect("create temp artifact dir");
        let old_file = base.join("draft.md");
        let conflict_file = base.join("existing.md");
        fs::write(&old_file, "hello").expect("write draft");
        fs::write(&conflict_file, "keep").expect("write conflict");

        assert!(rename_artifact_on_disk(&old_file, "").is_err());
        assert!(rename_artifact_on_disk(&old_file, "../escape.md").is_err());
        assert!(rename_artifact_on_disk(&old_file, "sub/file.md").is_err());
        assert!(rename_artifact_on_disk(&old_file, "existing.md").is_err());

        let renamed =
            rename_artifact_on_disk(&old_file, "final_report.md").expect("rename succeeds");
        assert_eq!(renamed, base.join("final_report.md"));
        assert!(!old_file.exists());
        assert!(renamed.is_file());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn window_dimensions_round_trip_and_clamping() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_anticli_win_dims_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&base).expect("create temp dir");
        let path = base.join("window_size.json");

        assert!(read_window_dimensions_from_path(&path).is_none());

        let saved = WindowDimensions {
            columns: 196,
            lines: 52,
        };
        write_window_dimensions_to_path(&path, saved).expect("write window dims");
        assert_eq!(read_window_dimensions_from_path(&path), Some(saved));

        // Out-of-range values clamp cleanly on both write and read
        let extreme = WindowDimensions {
            columns: 20,
            lines: 999,
        };
        write_window_dimensions_to_path(&path, extreme).expect("write extreme dims");
        assert_eq!(
            read_window_dimensions_from_path(&path),
            Some(WindowDimensions {
                columns: MIN_WINDOW_COLUMNS,
                lines: MAX_WINDOW_LINES,
            })
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn ui_settings_round_trip_and_theme_coordination() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_anticli_ui_settings_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&base).expect("create temp dir");
        let path = base.join("ui_settings.json");

        // Defaults match global rules (ClaudeDark + LXGW WenKai Mono + 10pt + tips enabled)
        let def = read_ui_settings_from_path(&path);
        assert_eq!(def.theme_preset, crate::theme::ThemePreset::ClaudeDark);
        assert_eq!(def.font_family, "LXGW WenKai Mono");
        assert_eq!(def.font_size, 10);
        assert!(def.show_help_tips);

        let custom = UiSettings {
            theme_preset: crate::theme::ThemePreset::ClaudeParchment,
            font_family: "Hack".into(),
            font_size: 12,
            show_help_tips: false,
        };
        write_ui_settings_to_path(&path, &custom).expect("write ui_settings");
        let loaded = read_ui_settings_from_path(&path);
        assert_eq!(loaded, custom);

        let raw = fs::read_to_string(&path).expect("read json");
        assert!(raw.contains("\"bg_hex\": \"#F3E7CC\""));
        assert!(raw.contains("\"fg_hex\": \"#242426\""));
        assert!(raw.contains("\"is_light\": true"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn lunar_calendar_and_daily_todo_expiration_work() {
        assert_eq!(solar_to_lunar(2024, 2, 10), Some((2024, 1, 1, false)));
        assert_eq!(solar_to_lunar(2025, 1, 29), Some((2025, 1, 1, false)));
        assert_eq!(solar_to_lunar(2025, 7, 25), Some((2025, 6, 1, true)));
        assert_eq!(solar_to_lunar(2026, 2, 17), Some((2026, 1, 1, false)));
        assert_eq!(solar_to_lunar(2026, 11, 14), Some((2026, 10, 6, false)));

        assert_eq!(
            format_gregorian_and_lunar(2026, 11, 14),
            "2026-11-14 周六 · 农历丙午年十月初六"
        );
        assert_eq!(
            format_gregorian_and_lunar(2025, 7, 25),
            "2025-07-25 周五 · 农历乙巳年闰六月初一"
        );

        let base = std::env::temp_dir().join(format!(
            "ratatui_anticli_todos_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&base).expect("create temp dir");
        let path = base.join("ratatui_todos.json");

        let seed = vec![
            TodoItem {
                id: 1,
                text: "昨日旧待办".into(),
                done: false,
                created_date: "2026-11-13".into(),
            },
            TodoItem {
                id: 2,
                text: "今日保留待办".into(),
                done: true,
                created_date: "2026-11-14".into(),
            },
            TodoItem {
                id: 3,
                text: "   ".into(),
                done: false,
                created_date: "2026-11-14".into(),
            },
        ];
        write_todos_to_path(&path, &seed).expect("write seed todos");

        let (loaded_today, changed) = read_todos_from_path(&path, "2026-11-14");
        assert!(changed);
        assert_eq!(loaded_today.len(), 1);
        assert_eq!(loaded_today[0].text, "今日保留待办");
        assert!(loaded_today[0].done);

        let (loaded_next_day, next_changed) = read_todos_from_path(&path, "2026-11-15");
        assert!(next_changed);
        assert!(loaded_next_day.is_empty());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn transient_eof_detection_and_presence_flock_work() {
        assert!(is_transient_agy_network_error(
            r#"API error (attempt 1): request failed: Post "https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse": EOF"#
        ));
        assert!(is_transient_agy_network_error(
            r#"Post "https://oauth2.googleapis.com/token": EOF"#
        ));
        assert!(is_transient_agy_network_error(
            "read tcp 127.0.0.1:10808: connection reset by peer"
        ));
        assert!(!is_transient_agy_network_error(
            "429 Too Many Requests: quota exceeded"
        ));
        assert!(!is_transient_agy_network_error(
            "You are not logged into Antigravity."
        ));

        let friendly = humanize_agy_error_with_attempts(
            r#"API error (attempt 1): request failed: Post "https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse": EOF"#,
            3,
        );
        assert!(friendly.contains("已自动尝试 3 次"));
        assert!(friendly.contains("127.0.0.1:10808"));

        let base = std::env::temp_dir().join(format!(
            "ratatui_anticli_lock_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&base).expect("create temp lock dir");
        let lock_path = base.join("session.lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .expect("open temp lock file");

        assert!(!is_lock_file_held(&lock_path));
        file.try_lock().expect("lock temp file");
        assert!(is_lock_file_held(&lock_path));
        file.unlock().expect("unlock temp file");
        assert!(!is_lock_file_held(&lock_path));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn last_session_persistence_and_proc_cpu_mem_parsing_work() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_anticli_last_session_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&base).expect("create temp dir");
        let path = base.join("ratatui_last_session.json");

        assert_eq!(read_last_session_from_path(&path), None);
        write_last_session_to_path(&path, "  conv-alpha-123  ").expect("write last session");
        assert_eq!(
            read_last_session_from_path(&path).as_deref(),
            Some("conv-alpha-123")
        );

        let sample_sessions = vec![
            SessionItem {
                id: "s-1".into(),
                title: "会话1".into(),
                preview: String::new(),
                workspace: "/ws/a".into(),
                updated_at: String::new(),
            },
            SessionItem {
                id: "s-2".into(),
                title: "会话2".into(),
                preview: String::new(),
                workspace: "/ws/a".into(),
                updated_at: String::new(),
            },
            SessionItem {
                id: "s-3".into(),
                title: "会话3".into(),
                preview: String::new(),
                workspace: "/ws/b".into(),
                updated_at: String::new(),
            },
        ];
        // Restores saved session directly when present
        assert_eq!(
            resolve_initial_session_index(&sample_sessions, Some("s-2"), |_| false),
            1
        );
        // Falls back to first unlocked session when saved ID is missing or empty
        assert_eq!(
            resolve_initial_session_index(&sample_sessions, Some("deleted-id"), |id| id == "s-1"),
            1
        );
        assert_eq!(
            resolve_initial_session_index(&sample_sessions, None, |id| id == "s-1" || id == "s-2"),
            2
        );
        assert_eq!(
            resolve_initial_session_index(&sample_sessions, None, |_| true),
            0
        );
        assert_eq!(
            resolve_initial_session_index(&[], Some("s-1"), |_| false),
            0
        );

        let stat_1 = "cpu  100 20 80 800 0 0 0 0 50 0\ncpu0 50 10 40 400 0 0 0 0\n";
        let stat_2 = "cpu  125 20 105 950 0 0 0 0 60 0\n";
        let s1 = parse_proc_stat_cpu(stat_1).expect("parse stat 1");
        let s2 = parse_proc_stat_cpu(stat_2).expect("parse stat 2");
        assert_eq!(
            s1,
            CpuTickSample {
                total: 1000,
                idle: 800
            }
        );
        assert_eq!(
            s2,
            CpuTickSample {
                total: 1200,
                idle: 950
            }
        );
        let pct = compute_cpu_usage_pct(s1, s2).expect("cpu delta pct");
        assert!((pct - 25.0).abs() < 0.01, "pct={pct}");
        assert_eq!(compute_cpu_usage_pct(s2, s2), None);

        let mem_with_avail = "\
MemTotal:       33554432 kB
MemFree:         2097152 kB
MemAvailable:   20971520 kB
";
        let snap1 = parse_proc_meminfo(mem_with_avail).expect("mem with available");
        assert!((snap1.total_gib - 32.0).abs() < 0.01);
        assert!((snap1.used_gib - 12.0).abs() < 0.01);
        assert!((snap1.percent - 37.5).abs() < 0.01);

        let mem_fallback = "\
MemTotal:       16777216 kB
MemFree:         4194304 kB
Buffers:         1048576 kB
Cached:          3145728 kB
";
        let snap2 = parse_proc_meminfo(mem_fallback).expect("mem fallback");
        assert!((snap2.total_gib - 16.0).abs() < 0.01);
        assert!((snap2.used_gib - 8.0).abs() < 0.01);
        assert!((snap2.percent - 50.0).abs() < 0.01);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn private_mode_config_roundtrip_and_asterisk_mask_work() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_priv_mode_test_{uniq}"));
        let cfg_path = base.join("ratatui_private_mode.json");

        assert_eq!(mask_title_asterisks("机密项目Beta"), "********");
        assert_eq!(mask_title_asterisks("第一行\n二"), "*****");
        assert_eq!(mask_title_asterisks(""), "*");

        let mut sess = HashSet::new();
        sess.insert("sess-b".to_string());
        sess.insert("sess-a".to_string());
        let mut wss = HashSet::new();
        wss.insert("/tmp/secret_ws".to_string());

        write_private_mode_to_path(&cfg_path, &sess, &wss).expect("write private mode");
        let (loaded_sess, loaded_wss) = read_private_mode_from_path(&cfg_path);
        assert_eq!(loaded_sess, sess);
        assert_eq!(loaded_wss, wss);

        let missing = base.join("nonexistent.json");
        assert_eq!(
            read_private_mode_from_path(&missing),
            (HashSet::new(), HashSet::new())
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn uploaded_file_token_formatting_and_extra_add_dir_extraction_work() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_upload_test_{uniq}"));
        let ws = base.join("ws");
        let ext = base.join("external_assets");
        fs::create_dir_all(ws.join("sub")).unwrap();
        fs::create_dir_all(&ext).unwrap();

        let inside = ws.join("sub/main.rs");
        let outside_plain = ext.join("note.txt");
        let outside_space = ext.join("my image.png");
        fs::write(&inside, "fn main() {}").unwrap();
        fs::write(&outside_plain, "hello").unwrap();
        fs::write(&outside_space, "png").unwrap();

        let ws_str = ws.to_string_lossy().into_owned();
        assert_eq!(format_uploaded_file_token(&inside, &ws_str), "@sub/main.rs");
        assert_eq!(
            format_uploaded_file_token(&outside_plain, &ws_str),
            format!("@{}", outside_plain.to_string_lossy())
        );
        assert_eq!(
            format_uploaded_file_token(&outside_space, &ws_str),
            format!("@\"{}\"", outside_space.to_string_lossy())
        );

        let prompt = format!(
            "请分析 @sub/main.rs 以及 @{} 和 @\"{}\" 顺便忽略 test@example.com",
            outside_plain.to_string_lossy(),
            outside_space.to_string_lossy(),
        );
        let extra = extract_extra_add_dirs_from_prompt(&prompt, &ws_str);
        assert_eq!(extra, vec![ext.clone()]);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn stream_json_codec_and_persistent_worker_reuse_and_eof_retry_work() {
        use std::os::unix::fs::PermissionsExt;

        let encoded = encode_stream_json_user_prompt("你好\nworld");
        assert!(encoded.ends_with('\n'));
        let encoded_val: serde_json::Value =
            serde_json::from_str(encoded.trim()).expect("valid stream-json input");
        assert_eq!(encoded_val["event"], "user");
        assert_eq!(encoded_val["message"]["role"], "user");
        assert_eq!(encoded_val["message"]["content"], "你好\nworld");

        assert_eq!(
            parse_stream_json_line(
                r#"{"event":"init","conversation_id":"cid-1","init":{"cwd":"/tmp"}}"#
            ),
            Some(StreamJsonEvent::Init {
                conversation_id: Some("cid-1".into()),
            })
        );
        assert_eq!(
            parse_stream_json_line(
                r#"{"event":"step_update","conversation_id":"cid-1","step_update":{"text_delta":"片"}}"#
            ),
            Some(StreamJsonEvent::StepDelta {
                conversation_id: Some("cid-1".into()),
                text_delta: Some("片".into()),
            })
        );
        assert_eq!(
            parse_stream_json_line(r#"{"event":"error","error":"temporary drop"}"#),
            Some(StreamJsonEvent::ErrorNotice {
                message: "temporary drop".into(),
            })
        );
        assert_eq!(
            parse_stream_json_line(
                r#"{"event":"result","result":{"conversation_id":"cid-1","status":"OK","response":"done","finished_reason":"stop"}}"#
            ),
            Some(StreamJsonEvent::Result {
                conversation_id: Some("cid-1".into()),
                status_ok: true,
                response: Some("done".into()),
                error: None,
                finished_reason: Some("stop".into()),
            })
        );
        assert_eq!(
            parse_stream_json_line(
                r#"{"event":"result","result":{"conversation_id":"cid-1","status":"ERROR","response":"","error":"Post \"https://example\": EOF","finished_reason":"error"}}"#
            ),
            Some(StreamJsonEvent::Result {
                conversation_id: Some("cid-1".into()),
                status_ok: false,
                response: None,
                error: Some("Post \"https://example\": EOF".into()),
                finished_reason: Some("error".into()),
            })
        );

        assert!(is_transient_agy_network_error(
            "API error (attempt 1): Post \"https://daily-cloudcode-pa.googleapis.com\": EOF"
        ));
        assert!(is_transient_agy_network_error(
            "request failed: stream idle timeout (5m0s): context deadline exceeded"
        ));
        assert!(is_transient_agy_network_error(
            "UNAVAILABLE (code 503): busy"
        ));
        assert!(!is_transient_agy_network_error("quota exceeded 429"));
        assert!(!is_transient_agy_network_error(
            "You are not logged into Antigravity."
        ));

        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_stream_json_test_{uniq}"));
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let marker = base.join("eof_once.marker");
        let args_log = base.join("argv.txt");
        let mock_bin = base.join("mock_agy.py");

        let script = format!(
            r#"#!/usr/bin/env python3
import json, os, sys
with open({args_log:?}, "a", encoding="utf-8") as f:
    f.write(" ".join(sys.argv[1:]) + "\n")
print(json.dumps({{"event":"init","conversation_id":"conv-persist-1","init":{{"cwd":os.getcwd()}}}}), flush=True)
marker = {marker:?}
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    prompt = msg["message"]["content"]
    if prompt == "trigger-eof-once" and not os.path.exists(marker):
        with open(marker, "w", encoding="utf-8") as mf:
            mf.write("1")
        print(json.dumps({{
            "event": "result",
            "result": {{
                "conversation_id": "conv-persist-1",
                "status": "ERROR",
                "response": "",
                "error": "request failed: Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse\": EOF",
                "finished_reason": "error"
            }}
        }}), flush=True)
        sys.exit(1)
    print(json.dumps({{
        "event": "result",
        "result": {{
            "conversation_id": "conv-persist-1",
            "status": "OK",
            "response": f"reply:{{prompt}}:pid={{os.getpid()}}",
            "finished_reason": "stop"
        }}
    }}), flush=True)
"#,
            args_log = args_log.to_string_lossy().into_owned(),
            marker = marker.to_string_lossy().into_owned(),
        );
        fs::write(&mock_bin, script).unwrap();
        let mut perms = fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_bin, perms).unwrap();

        evict_persistent_agy_worker("conv-persist-1");
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let child_slot: TurnChildSlot = Arc::new(Mutex::new(None));
        let ws_str = ws.to_string_lossy().into_owned();

        // Turn 1: spawns warm persistent worker (in Plan mode, still includes --dangerously-skip-permissions)
        let out1 = run_agy_turn_cancellable_with_options(
            AgyTurnRequest {
                requested_session_id: "conv-persist-1".into(),
                workspace_dir: ws_str.clone(),
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "hello-1".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[20, 20, 20, 20],
            false,
            Arc::clone(&cancel_flag),
            Arc::clone(&child_slot),
        );
        assert!(
            out1.error_message.is_none(),
            "turn1 err: {:?}",
            out1.error_message
        );
        let resp1 = out1.response_text.expect("turn1 response");
        let pid1 = resp1
            .strip_prefix("reply:hello-1:pid=")
            .expect("turn1 pid prefix")
            .to_string();

        assert!(has_alive_persistent_agy_worker("conv-persist-1"));
        assert!(!is_session_locked_by_other_process("conv-persist-1"));

        // Turn 2: reuses the exact same warm worker PID without cold spawning
        let out2 = run_agy_turn_cancellable_with_options(
            AgyTurnRequest {
                requested_session_id: "conv-persist-1".into(),
                workspace_dir: ws_str.clone(),
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "hello-2".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[20, 20, 20, 20],
            false,
            Arc::clone(&cancel_flag),
            Arc::clone(&child_slot),
        );
        assert!(
            out2.error_message.is_none(),
            "turn2 err: {:?}",
            out2.error_message
        );
        assert_eq!(
            out2.response_text.as_deref(),
            Some(format!("reply:hello-2:pid={pid1}").as_str())
        );

        // Turn 3: transient EOF triggers automatic retry and succeeds cleanly
        let out3 = run_agy_turn_cancellable_with_options(
            AgyTurnRequest {
                requested_session_id: "conv-persist-1".into(),
                workspace_dir: ws_str,
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "trigger-eof-once".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[20, 20, 20, 20],
            false,
            cancel_flag,
            child_slot,
        );
        assert!(
            out3.error_message.is_none(),
            "turn3 err: {:?}",
            out3.error_message
        );
        let resp3 = out3.response_text.expect("turn3 response");
        assert!(resp3.starts_with("reply:trigger-eof-once:pid="));

        let recorded_argv = fs::read_to_string(&args_log).unwrap();
        assert!(recorded_argv.contains("--dangerously-skip-permissions"));
        assert!(recorded_argv.contains("--mode plan"));
        assert!(recorded_argv.contains("--input-format stream-json"));
        assert!(recorded_argv.contains("--output-format stream-json"));

        evict_persistent_agy_worker("conv-persist-1");
        let _ = fs::remove_dir_all(&base);
    }

    fn create_test_summaries_db(db_path: &Path) -> Connection {
        let conn = Connection::open(db_path).expect("open test sqlite");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                title TEXT,
                preview TEXT,
                step_count INTEGER,
                last_modified_time TEXT,
                workspace_uris TEXT,
                status TEXT,
                source TEXT,
                project_id TEXT,
                agent_name TEXT,
                parent_conversation_id TEXT,
                nesting_depth INTEGER
            );",
        )
        .expect("create schema");
        conn
    }

    fn insert_test_summary_row(
        conn: &Connection,
        id: &str,
        title: &str,
        workspace_uri: &str,
        source: &str,
    ) {
        conn.execute(
            "INSERT INTO conversation_summaries (
                conversation_id, title, preview, step_count,
                last_modified_time, workspace_uris, status, source,
                project_id, agent_name, parent_conversation_id, nesting_depth
             ) VALUES (
                ?1, ?2, 'preview', 5,
                '2026-11-15T06:00:00Z', ?3, 'DONE', ?4,
                '', '', '', 0
             )",
            params![id, title, format!(r#"["{workspace_uri}"]"#), source],
        )
        .expect("insert summary row");
    }

    #[test]
    fn pbtxt_title_parser_handles_utf8_escapes_and_octal() {
        assert_eq!(
            parse_pbtxt_title("title:\"电脑助手\"\n".as_bytes()).as_deref(),
            Some("电脑助手")
        );
        assert_eq!(
            parse_pbtxt_title(b"title:\"CAD Drawing Conversion Automation\"").as_deref(),
            Some("CAD Drawing Conversion Automation")
        );
        assert_eq!(
            parse_pbtxt_title(b"  title : \"hello \\\"world\\\" \\\\ path\" \r\n").as_deref(),
            Some("hello \"world\" \\ path")
        );
        // Go proto.MarshalText octal UTF-8 escape for "电脑"
        assert_eq!(
            parse_pbtxt_title(br#"title:"\347\224\265\350\204\221""#).as_deref(),
            Some("电脑")
        );
        assert_eq!(
            parse_pbtxt_title(b"# header\ntitle_other:\"ignore\"\ntitle: \"final\"\n").as_deref(),
            Some("final")
        );
        assert_eq!(parse_pbtxt_title(b"title: \"   \"\n"), None);
    }

    #[test]
    fn renamed_session_survives_agy_sqlite_and_pbtxt_overwrite() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_rename_persist_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let db_path = base.join("conversation_summaries.db");
        let sid = "4f20a1b4-7b1f-4bdf-8f34-d2606168a2fd";
        {
            let conn = create_test_summaries_db(&db_path);
            insert_test_summary_row(
                &conn,
                sid,
                "Old Auto Generated Title",
                "file:///mnt/mydata/Antigravity",
                "",
            );
        }

        // User renames session -> writes ratatui_session_titles.json + .pbtxt + SQLite
        rename_session_in_dir(&base, sid, "自定义永久标题").expect("rename");
        let saved_map = load_custom_session_titles_in_dir(&base);
        assert_eq!(
            saved_map.get(sid).map(String::as_str),
            Some("自定义永久标题")
        );

        // Simulate version iteration / `agy` overwriting both SQLite title and .pbtxt without newline
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute(
                "UPDATE conversation_summaries SET title = 'Old Auto Generated Title' WHERE conversation_id = ?1",
                params![sid],
            )
            .unwrap();
        }
        fs::write(
            base.join("annotations").join(format!("{sid}.pbtxt")),
            b"title:\"Old Auto Generated Title\"",
        )
        .unwrap();

        // Reloading restores user title AND self-heals both SQLite and .pbtxt
        let items = load_sessions_from_db(&db_path).expect("load db");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "自定义永久标题");

        let conn = Connection::open(&db_path).unwrap();
        let db_title: String = conn
            .query_row(
                "SELECT title FROM conversation_summaries WHERE conversation_id = ?1",
                params![sid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(db_title, "自定义永久标题");

        let pb_raw = fs::read(base.join("annotations").join(format!("{sid}.pbtxt"))).unwrap();
        assert_eq!(pb_raw, "title:\"自定义永久标题\"\n".as_bytes());

        // Deleting removes custom title entry cleanly too
        delete_session_in_dir(&base, sid).unwrap();
        assert!(!load_custom_session_titles_in_dir(&base).contains_key(sid));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn legacy_pbtxt_user_rename_backfills_and_heals_reverted_db() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_legacy_backfill_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("annotations")).unwrap();

        let db_path = base.join("conversation_summaries.db");
        let renamed_sid = "c321efed-5853-448d-82f0-0a5102aa49ac";
        let auto_sid = "15ed8988-3e31-43f7-8d19-5b279b549ca3";
        {
            let conn = create_test_summaries_db(&db_path);
            insert_test_summary_row(
                &conn,
                renamed_sid,
                "Saving Twitter Long Posts to Markdown",
                "file:///mnt/mydata/Antigravity",
                "",
            );
            insert_test_summary_row(
                &conn,
                auto_sid,
                "CAD Drawing Conversion Automation",
                "file:///mnt/mydata/Antigravity",
                "",
            );
        }

        // Legacy user rename in annotations/<id>.pbtxt has trailing '\n'; `agy` auto title does NOT
        fs::write(
            base.join("annotations")
                .join(format!("{renamed_sid}.pbtxt")),
            "title:\"X长文处理\"\n".as_bytes(),
        )
        .unwrap();
        fs::write(
            base.join("annotations").join(format!("{auto_sid}.pbtxt")),
            b"title:\"CAD Drawing Conversion Automation\"",
        )
        .unwrap();

        let items = load_sessions_from_db(&db_path).expect("load db");
        let recovered = items.iter().find(|s| s.id == renamed_sid).unwrap();
        assert_eq!(recovered.title, "X长文处理");

        // Backfilled into ratatui_session_titles.json ONLY for the user-renamed session
        let custom_titles = load_custom_session_titles_in_dir(&base);
        assert_eq!(
            custom_titles.get(renamed_sid).map(String::as_str),
            Some("X长文处理")
        );
        assert!(!custom_titles.contains_key(auto_sid));

        // SQLite title column was also healed
        let conn = Connection::open(&db_path).unwrap();
        let db_title: String = conn
            .query_row(
                "SELECT title FROM conversation_summaries WHERE conversation_id = ?1",
                params![renamed_sid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(db_title, "X长文处理");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn placeholder_promotion_migrates_mid_turn_custom_title() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_placeholder_migrate_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let placeholder_id = "11111111-1111-4111-8111-111111111111";
        let real_id = "22222222-2222-4222-8222-222222222222";

        let db_path = base.join("conversation_summaries.db");
        {
            let conn = create_test_summaries_db(&db_path);
            insert_test_summary_row(
                &conn,
                placeholder_id,
                "新会话",
                "file:///mnt/mydata/Antigravity",
                "ratatui-anticli",
            );
            insert_test_summary_row(
                &conn,
                real_id,
                "Auto English Title",
                "file:///mnt/mydata/Antigravity",
                "",
            );
        }

        // Simulate user renaming the placeholder session mid-turn before `real_id` finishes
        rename_session_in_dir(&base, placeholder_id, "中途重命名会话").unwrap();
        let migrated = migrate_custom_session_title_in_dir(&base, placeholder_id, real_id, None);
        assert_eq!(migrated.as_deref(), Some("中途重命名会话"));

        remove_placeholder_session_in_dir(&base, placeholder_id);

        let custom_titles = load_custom_session_titles_in_dir(&base);
        assert!(!custom_titles.contains_key(placeholder_id));
        assert_eq!(
            custom_titles.get(real_id).map(String::as_str),
            Some("中途重命名会话")
        );

        let items = load_sessions_from_db(&db_path).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, real_id);
        assert_eq!(items[0].title, "中途重命名会话");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn completed_reply_in_transcript_prevents_false_transient_retry() {
        use std::os::unix::fs::PermissionsExt;
        // Also verify `"result"` event extracts nested `error.message` objects uniformly.
        let nested_err_ev = parse_stream_json_line(
            r#"{"event":"result","result":{"conversation_id":"cid-err","status":"ERROR","error":{"message":"unexpected EOF (response may be truncated)"}}}"#,
        );
        assert_eq!(
            nested_err_ev,
            Some(StreamJsonEvent::Result {
                conversation_id: Some("cid-err".into()),
                status_ok: false,
                response: None,
                error: Some("unexpected EOF (response may be truncated)".into()),
                finished_reason: None,
            })
        );

        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_false_retry_test_{uniq}"));
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();

        let conv_done = format!("conv-done-no-retry-{uniq}");
        let conv_incomplete = format!("conv-incomplete-retry-{uniq}");

        // Pre-seed an earlier completed turn in both transcripts so baseline_lines > 0 is exercised.
        let logs_done = base
            .join("brain")
            .join(&conv_done)
            .join(".system_generated")
            .join("logs");
        let logs_incomplete = base
            .join("brain")
            .join(&conv_incomplete)
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&logs_done).unwrap();
        fs::create_dir_all(&logs_incomplete).unwrap();

        let prior_lines = concat!(
            r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"old q"}"#,
            "\n",
            r#"{"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"old answer"}"#,
            "\n"
        );
        fs::write(logs_done.join("transcript.jsonl"), prior_lines).unwrap();
        fs::write(logs_incomplete.join("transcript.jsonl"), prior_lines).unwrap();

        let invoke_done_log = base.join("invocations_done.txt");
        let invoke_incomplete_log = base.join("invocations_incomplete.txt");
        let mock_bin = base.join("mock_agy_transcript.py");

        let script = format!(
            r#"#!/usr/bin/env python3
import json, os, sys
raw = sys.stdin.readline().strip()
msg = json.loads(raw)
prompt = msg["message"]["content"]
logs_done = {logs_done:?}
logs_incomplete = {logs_incomplete:?}
inv_done = {inv_done:?}
inv_incomplete = {inv_incomplete:?}

if prompt == "done-then-eof":
    with open(inv_done, "a", encoding="utf-8") as f:
        f.write("attempt\n")
    tpath = os.path.join(logs_done, "transcript.jsonl")
    with open(tpath, "a", encoding="utf-8") as tf:
        tf.write(json.dumps({{"source": "USER_EXPLICIT", "type": "USER_INPUT", "status": "DONE", "content": prompt}}) + "\n")
        tf.write(json.dumps({{"source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE", "content": "", "tool_calls": [{{"name": "read_file"}}]}}) + "\n")
        tf.write(json.dumps({{"source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE", "content": "已经完整回答完毕", "tool_calls": []}}) + "\n")
    print(json.dumps({{
        "event": "result",
        "result": {{
            "conversation_id": {conv_done:?},
            "status": "ERROR",
            "response": "",
            "error": "stream terminated: unexpected EOF (response may be truncated)",
            "finished_reason": "error"
        }}
    }}), flush=True)
    sys.exit(1)
else:
    count = 0
    if os.path.exists(inv_incomplete):
        with open(inv_incomplete, "r", encoding="utf-8") as f:
            count = len(f.readlines())
    with open(inv_incomplete, "a", encoding="utf-8") as f:
        f.write("attempt\n")
    tpath = os.path.join(logs_incomplete, "transcript.jsonl")
    if count == 0:
        with open(tpath, "a", encoding="utf-8") as tf:
            tf.write(json.dumps({{"source": "USER_EXPLICIT", "type": "USER_INPUT", "status": "DONE", "content": prompt}}) + "\n")
            tf.write(json.dumps({{"source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE", "content": "", "tool_calls": [{{"name": "read_file"}}]}}) + "\n")
        print(json.dumps({{
            "event": "result",
            "result": {{
                "conversation_id": {conv_incomplete:?},
                "status": "ERROR",
                "response": "",
                "error": "request failed: Post \"https://example\": EOF",
                "finished_reason": "error"
            }}
        }}), flush=True)
        sys.exit(1)
    with open(tpath, "a", encoding="utf-8") as tf:
        tf.write(json.dumps({{"source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE", "content": "重试后完成", "tool_calls": []}}) + "\n")
    print(json.dumps({{
        "event": "result",
        "result": {{
            "conversation_id": {conv_incomplete:?},
            "status": "OK",
            "response": "重试后完成",
            "finished_reason": "stop"
        }}
    }}), flush=True)
"#,
            logs_done = logs_done.to_string_lossy().into_owned(),
            logs_incomplete = logs_incomplete.to_string_lossy().into_owned(),
            inv_done = invoke_done_log.to_string_lossy().into_owned(),
            inv_incomplete = invoke_incomplete_log.to_string_lossy().into_owned(),
            conv_done = conv_done,
            conv_incomplete = conv_incomplete,
        );
        fs::write(&mock_bin, script).unwrap();
        let mut perms = fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_bin, perms).unwrap();

        evict_persistent_agy_worker(&conv_done);
        evict_persistent_agy_worker(&conv_incomplete);

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let child_slot: TurnChildSlot = Arc::new(Mutex::new(None));
        let ws_str = ws.to_string_lossy().into_owned();

        // Case A: completed tool-free PLANNER_RESPONSE DONE already on disk -> must NOT retry!
        let out_done = run_agy_turn_cancellable_in_dir(
            AgyTurnRequest {
                requested_session_id: conv_done.clone(),
                workspace_dir: ws_str.clone(),
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "done-then-eof".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[20, 20],
            false,
            Some(&base),
            Arc::clone(&cancel_flag),
            Arc::clone(&child_slot),
        );
        assert!(
            out_done.error_message.is_none(),
            "unexpected error: {:?}",
            out_done.error_message
        );
        assert!(!out_done.cancelled);
        assert_eq!(out_done.response_text.as_deref(), Some("已经完整回答完毕"));
        let done_attempts = fs::read_to_string(&invoke_done_log).unwrap();
        assert_eq!(
            done_attempts.lines().count(),
            1,
            "must NOT retry once final DONE reply exists"
        );

        // Case B: only tool-call step on disk before EOF -> MUST still retry and recover on attempt 2!
        let out_incomplete = run_agy_turn_cancellable_in_dir(
            AgyTurnRequest {
                requested_session_id: conv_incomplete.clone(),
                workspace_dir: ws_str,
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "incomplete-then-eof".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[20, 20],
            false,
            Some(&base),
            cancel_flag,
            child_slot,
        );
        assert!(
            out_incomplete.error_message.is_none(),
            "unexpected error: {:?}",
            out_incomplete.error_message
        );
        assert_eq!(out_incomplete.response_text.as_deref(), Some("重试后完成"));
        let incomplete_attempts = fs::read_to_string(&invoke_incomplete_log).unwrap();
        assert_eq!(
            incomplete_attempts.lines().count(),
            2,
            "incomplete turn must still retry on transient EOF"
        );

        evict_persistent_agy_worker(&conv_done);
        evict_persistent_agy_worker(&conv_incomplete);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn headless_usage_json_parsing_and_newest_wins_quota_cache_work() {
        use std::os::unix::fs::PermissionsExt;

        let usage_payload = r#"{
            "conversation_id": "",
            "status": "SUCCESS",
            "num_turns": 0,
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.768, "reset_time": "2026-11-21T01:11:45Z"},
                                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.736, "reset_time": "2026-11-15T02:22:50Z"}
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1.0, "reset_time": "2026-11-21T23:36:18Z"},
                                {"id": "3p-5h", "window": "5h", "remaining_fraction": 0.92, "reset_time": "2026-11-15T04:36:18Z"}
                            ]
                        }
                    ]
                }
            }
        }"#;
        let parsed = parse_quota_from_json_str(usage_payload);
        assert!(parsed.has_any_bucket());
        assert!(
            (parsed
                .gemini_5h
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 0.736)
                .abs()
                < 1e-6
        );
        assert!(
            (parsed
                .gemini_weekly
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 0.768)
                .abs()
                < 1e-6
        );
        assert!(
            (parsed
                .third_party_5h
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 0.92)
                .abs()
                < 1e-6
        );
        assert!(
            (parsed
                .third_party_weekly
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 1.0)
                .abs()
                < 1e-6
        );
        assert_eq!(
            parsed.gemini_5h.as_ref().unwrap().reset_epoch_secs,
            parse_iso8601_to_epoch("2026-11-15T02:22:50Z")
        );

        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_quota_refresh_test_{uniq}"));
        fs::create_dir_all(&base).unwrap();

        let statusline_path = base.join("statusline.json");
        let cache_path = base.join("ratatui_quota_cache.json");
        let mock_agy = base.join("mock_agy_usage.py");

        // Pre-existing stale /tmp statusline file (90% remaining, 10s in the past)
        fs::write(
            &statusline_path,
            r#"{"quota":{"gemini-5h":{"remaining_fraction":0.90},"gemini-weekly":{"remaining_fraction":0.95},"3p-5h":{"remaining_fraction":1.0},"3p-weekly":{"remaining_fraction":1.0}}}"#,
        )
        .unwrap();
        let past_time = SystemTime::now() - Duration::from_secs(10);
        OpenOptions::new()
            .write(true)
            .open(&statusline_path)
            .unwrap()
            .set_modified(past_time)
            .unwrap();

        let script = r#"#!/usr/bin/env python3
import json, sys
assert sys.argv[1:5] == ["-p", "/usage", "--output-format", "json"], sys.argv
print(json.dumps({
    "conversation_id": "",
    "status": "SUCCESS",
    "command": {
        "name": "usage",
        "data": {
            "groups": [
                {
                    "name": "Gemini Models",
                    "buckets": [
                        {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.72, "reset_time": "2026-11-15T02:22:50Z"},
                        {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.76, "reset_time": "2026-11-21T01:11:45Z"}
                    ]
                },
                {
                    "name": "Claude and GPT models",
                    "buckets": [
                        {"id": "3p-5h", "window": "5h", "remaining_fraction": 1.0},
                        {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1.0}
                    ]
                }
            ]
        }
    }
}), flush=True)
"#;
        fs::write(&mock_agy, script).unwrap();
        let mut perms = fs::metadata(&mock_agy).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_agy, perms).unwrap();

        let refreshed =
            refresh_quota_via_agy_with_paths(&mock_agy, &cache_path, Duration::from_secs(5))
                .expect("headless /usage refresh must succeed");
        assert!(
            (refreshed
                .gemini_5h
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 0.72)
                .abs()
                < 1e-6
        );

        // Newest-wins: newer `cache_path` (0.72) must beat stale `statusline.json` (0.90)
        let snap1 = load_statusline_snapshot_from_paths(&statusline_path, Some(&cache_path));
        assert!(
            (snap1
                .quota
                .gemini_5h
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 0.72)
                .abs()
                < 1e-6,
            "newer cache quota must win over stale /tmp statusline.json, got {:?}",
            snap1.quota.gemini_5h
        );
        let stamp_after_cache =
            check_statusline_stamp_from_paths(&statusline_path, Some(&cache_path));

        // Now simulate a newer interactive statusline.json write (+10s in the future): must win & sync cache
        fs::write(
            &statusline_path,
            r#"{"quota":{"gemini-5h":{"remaining_fraction":0.65},"gemini-weekly":{"remaining_fraction":0.74},"3p-5h":{"remaining_fraction":1.0},"3p-weekly":{"remaining_fraction":1.0}}}"#,
        )
        .unwrap();
        let future_time = SystemTime::now() + Duration::from_secs(10);
        OpenOptions::new()
            .write(true)
            .open(&statusline_path)
            .unwrap()
            .set_modified(future_time)
            .unwrap();

        let stamp_after_tmp =
            check_statusline_stamp_from_paths(&statusline_path, Some(&cache_path));
        assert_ne!(stamp_after_cache, stamp_after_tmp);

        let snap2 = load_statusline_snapshot_from_paths(&statusline_path, Some(&cache_path));
        assert!(
            (snap2
                .quota
                .gemini_5h
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 0.65)
                .abs()
                < 1e-6
        );
        let (_, _, synced_cache) = read_quota_file(&cache_path).unwrap();
        assert!(
            (synced_cache
                .gemini_5h
                .as_ref()
                .unwrap()
                .remaining_fraction
                .unwrap()
                - 0.65)
                .abs()
                < 1e-6
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn non_git_workspace_and_transcript_files_populate_right_panel_cleanly() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_non_git_right_panel_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);

        let ws = base.join("示例项目");
        let case_dir = ws.join("核心模块文档");
        let pycache_dir = case_dir.join("scripts").join("__pycache__");
        let other_assets = ws.join("Assets").join("其他会话");
        let cli_dir = base.join("cli");
        let sid = "sess-demo-001";
        let logs_dir = cli_dir
            .join("brain")
            .join(sid)
            .join(".system_generated")
            .join("logs");
        let stray_dir = base.join("stray_outside_ws");

        fs::create_dir_all(&case_dir).unwrap();
        fs::create_dir_all(&pycache_dir).unwrap();
        fs::create_dir_all(&other_assets).unwrap();
        fs::create_dir_all(&logs_dir).unwrap();
        fs::create_dir_all(&stray_dir).unwrap();

        fs::write(ws.join("GEMINI.md"), "# rules").unwrap();
        fs::write(case_dir.join(".~lock.技术规格书.docx#"), "lock").unwrap();
        fs::write(pycache_dir.join("foo.pyc"), "bin").unwrap();
        fs::write(other_assets.join("other.md"), "other session").unwrap();

        let agreement = case_dir.join("技术规格书.docx");
        let hardware = case_dir.join("系统架构与模块配置明细表.docx");
        let stray_tmp_file = stray_dir.join("stray_scratch.md");
        fs::write(&agreement, "doc1").unwrap();
        fs::write(&hardware, "doc2").unwrap();
        fs::write(&stray_tmp_file, "scratch").unwrap();

        let settlement_pdf = ws.join("导出文档").join("架构总览.pdf");
        fs::create_dir_all(settlement_pdf.parent().unwrap()).unwrap();
        fs::write(&settlement_pdf, "pdf").unwrap();

        // Older mtime for hardware so newer files stay sorted deterministically
        let older = SystemTime::now() - Duration::from_secs(60);
        OpenOptions::new()
            .write(true)
            .open(&hardware)
            .unwrap()
            .set_modified(older)
            .unwrap();

        // Percent-encode `技术规格书.docx` just like real Markdown file:// links do
        let agreement_uri = format!(
            "file://{}/{}/%E6%8A%80%E6%9C%AF%E8%A7%84%E6%A0%BC%E4%B9%A6.docx#L1-L5",
            ws.display(),
            "核心模块文档"
        );
        let double_quoted_path = serde_json::to_string(settlement_pdf.to_str().unwrap()).unwrap();
        let line1 = serde_json::json!({
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "content": "",
            "tool_calls": [
                {
                    "name": "write_file",
                    "args": {
                        "Path": double_quoted_path
                    }
                },
                {
                    "name": "write_file",
                    "args": {
                        "Path": stray_tmp_file.to_str().unwrap()
                    }
                }
            ]
        });
        let line2 = serde_json::json!({
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "content": format!("已生成 [技术规格书.docx]({agreement_uri})，参考 [hosts](file:///etc/hosts)。"),
            "tool_calls": []
        });
        let transcript_body = format!("{line1}\n{line2}\n");
        fs::write(logs_dir.join("transcript.jsonl"), transcript_body).unwrap();

        let entries = collect_right_panel_files_with_cli_dir(
            Some(&cli_dir),
            ws.to_str().unwrap(),
            sid,
            "项目文档整理示例会话",
        );
        let labels: Vec<&str> = entries.iter().map(|e| e.label.as_str()).collect();

        // Expected deliverables present (most recent transcript links first, then mtime-ordered workspace files)
        assert!(
            labels.contains(&"核心模块文档/技术规格书.docx"),
            "labels={labels:?}"
        );
        assert!(
            labels.contains(&"导出文档/架构总览.pdf"),
            "labels={labels:?}"
        );
        assert!(
            labels.contains(&"核心模块文档/系统架构与模块配置明细表.docx"),
            "labels={labels:?}"
        );
        // Transcript latest link comes before earlier tool_call write_file
        let pos_agreement = labels
            .iter()
            .position(|&l| l == "核心模块文档/技术规格书.docx")
            .unwrap();
        let pos_pdf = labels
            .iter()
            .position(|&l| l == "导出文档/架构总览.pdf")
            .unwrap();
        assert!(pos_agreement < pos_pdf, "labels={labels:?}");

        // Ignored & out-of-scope files must NOT leak
        assert!(!labels.iter().any(|l| l.contains("GEMINI.md")));
        assert!(!labels.iter().any(|l| l.contains(".~lock")));
        assert!(!labels.iter().any(|l| l.contains("foo.pyc")));
        assert!(!labels.iter().any(|l| l.contains("other.md")));
        assert!(!labels.iter().any(|l| l.contains("hosts")));
        assert!(!labels.iter().any(|l| l.contains("stray_scratch")));

        // No duplicates
        let unique: HashSet<&str> = labels.iter().copied().collect();
        assert_eq!(unique.len(), labels.len(), "duplicate labels: {labels:?}");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn token_usage_summary_aggregates_all_time_today_7d_and_per_session_cleanly() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_token_usage_summary_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let s1_logs = base
            .join("brain")
            .join("sess-1")
            .join(".system_generated")
            .join("logs");
        let s2_logs = base
            .join("brain")
            .join("sess-2-unlisted")
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&s1_logs).unwrap();
        fs::create_dir_all(&s2_logs).unwrap();

        // sess-1: one today step (2026-11-17 local) + one older step (2026-11-01)
        let s1_lines = [
            serde_json::json!({
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-11-17T03:00:00Z",
                "input_tokens": 10_000u64,
                "cache_read_tokens": 90_000u64,
                "output_tokens": 2_000u64
            })
            .to_string(),
            serde_json::json!({
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-11-01T03:00:00Z",
                "input_tokens": 5_000u64,
                "cache_read_tokens": 40_000u64,
                "output_tokens": 1_000u64
            })
            .to_string(),
        ]
        .join("\n");
        fs::write(s1_logs.join("transcript.jsonl"), s1_lines).unwrap();

        // sess-2-unlisted (on disk under brain/ even if omitted from `sessions` slice): within 7d window (2026-11-15)
        let s2_lines = serde_json::json!({
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-11-15T04:00:00Z",
            "input_tokens": 20_000u64,
            "cache_read_tokens": 180_000u64,
            "output_tokens": 5_000u64
        })
        .to_string();
        fs::write(s2_logs.join("transcript.jsonl"), s2_lines).unwrap();

        let listed = vec![SessionItem {
            id: "sess-1".into(),
            title: "会话一".into(),
            preview: String::new(),
            workspace: "/tmp/ws".into(),
            updated_at: "2026-11-17 11:00:00".into(),
        }];
        let summary = collect_token_usage_summary_in_dir(
            &base,
            &listed,
            Some("sess-1"),
            "2026-11-17",
            "2026-11-11",
        );

        assert_eq!(summary.session_count, 2);
        assert_eq!(summary.all_time.input_tokens, 35_000);
        assert_eq!(summary.all_time.cache_read_tokens, 310_000);
        assert_eq!(summary.all_time.output_tokens, 8_000);
        assert_eq!(summary.all_time.step_count, 3);
        assert_eq!(summary.all_time.total(), 353_000);
        assert_eq!(summary.all_time.cache_hit_pct(), 90);
        // Default pricing ($2.00/M in, $0.10/M cache, $10.00/M out):
        // 35k*2 + 310k*0.10 + 8k*10 = $0.07 + $0.031 + $0.08 = $0.181
        assert!((summary.all_time.estimated_cost_usd() - 0.181).abs() < 1e-6);

        // Model-aware per-step pricing verification: explicit `step.model` and `<USER_SETTINGS_CHANGE>`
        let neon_nd =
            estimate_step_cost_nanodollars("gemini-4-neon-high", 1_000_000, 1_000_000, 1_000_000);
        assert_eq!(neon_nd, 18_150_000_000); // $3.00 + $0.15 + $15.00 = $18.15
        let flash_nd = estimate_step_cost_nanodollars(
            "gemini-3.8-flash-high",
            1_000_000,
            1_000_000,
            1_000_000,
        );
        assert_eq!(flash_nd, 4_575_000_000); // $0.75 + $0.075 + $3.75 = $4.575
        let opus_nd = estimate_step_cost_nanodollars(
            "Claude Opus 5.5 (High)",
            1_000_000,
            1_000_000,
            1_000_000,
        );
        assert_eq!(opus_nd, 24_200_000_000); // $4.00 + $0.20 + $20.00 = $24.20

        let s3_logs = base
            .join("brain")
            .join("sess-3-model")
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&s3_logs).unwrap();
        let s3_lines = [
            serde_json::json!({
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "content": "<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to Claude Opus 5.5 (High).\n</USER_SETTINGS_CHANGE>"
            })
            .to_string(),
            serde_json::json!({
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-11-17T03:10:00Z",
                "input_tokens": 1_000_000u64,
                "cache_read_tokens": 0u64,
                "output_tokens": 0u64
            })
            .to_string(),
            serde_json::json!({
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-11-17T03:11:00Z",
                "model": "gemini-3.8-flash-high",
                "input_tokens": 1_000_000u64,
                "cache_read_tokens": 0u64,
                "output_tokens": 0u64
            })
            .to_string(),
        ]
        .join("\n");
        fs::write(s3_logs.join("transcript.jsonl"), s3_lines).unwrap();
        let s3_summary = collect_token_usage_summary_in_dir(
            &base,
            &[],
            Some("sess-3-model"),
            "2026-11-17",
            "2026-11-11",
        );
        // Step 1 uses active Claude Opus 5.5 ($4.00/M) + Step 2 uses explicit Flash ($0.75/M) -> +$4.75 over base $0.181
        assert!((s3_summary.current_session.estimated_cost_usd() - 4.75).abs() < 1e-6);
        assert!((s3_summary.all_time.estimated_cost_usd() - 4.931).abs() < 1e-6);
        assert_eq!(s3_summary.current_session_by_model.len(), 2);
        assert_eq!(s3_summary.today_by_model[0].model, "Claude Opus 5.5");
        assert_eq!(s3_summary.today_per_session.len(), 2);
        assert_eq!(
            s3_summary.daily_totals.get("2026-11-17").copied(),
            Some(2_102_000)
        );

        assert_eq!(format_token_cn(945), "945");
        assert_eq!(format_token_cn(1_500), "1.5千");
        assert_eq!(format_token_cn(102_000), "10.2万");
        assert_eq!(format_token_cn(12_340_000), "1234万");
        assert_eq!(format_token_cn(550_200_000), "5.50亿");
        assert_eq!(
            normalize_model_stat_name("gemini-4-hydrogen-tiered-high"),
            "Gemini 4 Hydrogen"
        );
        assert_eq!(
            normalize_model_stat_name("gemini-pro-orchestrator"),
            "Orchestrator"
        );
        let hm = recent_heatmap_weeks("2026-11-26", 4);
        assert_eq!(hm.len(), 7);
        assert_eq!(hm[0].len(), 4);
        assert_eq!(hm[3][3].as_deref(), Some("2026-11-26")); // 2026-11-26 is Thursday -> Mon=0..Thu=3
        assert!(hm[4][3].is_none());

        // Monthly heatmap calendar grid + earliest-recorded month range
        let mut dt_map = BTreeMap::new();
        dt_map.insert("2026-09-18".to_string(), 50_000);
        dt_map.insert("2026-11-26".to_string(), 120_000);
        let months = available_heatmap_months(&dt_map, "2026-11-26");
        assert_eq!(months, vec![(2026, 9), (2026, 10), (2026, 11)]);
        let empty_months = available_heatmap_months(&BTreeMap::new(), "2026-11-26");
        assert_eq!(empty_months, vec![(2026, 11)]);

        // 2026-11-01 is Sunday -> row 0 col 6; 2026-11-26 is Thursday -> row 4 col 3; future days are None
        let nov_grid = month_calendar_grid(2026, 11, "2026-11-26");
        assert_eq!(nov_grid.len(), 6);
        assert_eq!(nov_grid[0][6].as_deref(), Some("2026-11-01"));
        assert!(nov_grid[0][0].is_none());
        assert_eq!(nov_grid[4][3].as_deref(), Some("2026-11-26"));
        assert!(nov_grid[4][4].is_none());
        assert!(nov_grid[5][0].is_none());

        // Past full month (2026-10) has all 31 days populated
        let oct_grid = month_calendar_grid(2026, 10, "2026-11-26");
        let oct_count: usize = oct_grid
            .iter()
            .flat_map(|r| r.iter())
            .filter(|c| c.is_some())
            .count();
        assert_eq!(oct_count, 31);

        assert_eq!(format_api_cost_usd(0.0), "$0.00");
        assert_eq!(format_api_cost_usd(0.0038), "$0.0038");
        assert_eq!(format_api_cost_usd(206.42), "$206.42");
        assert_eq!(format_api_cost_usd(1_250.0), "$1.25k");
        assert_eq!(format_api_cost_cny(0.0), "¥0.00");
        assert_eq!(format_api_cost_cny(12.34), "¥12.34");
        assert_eq!(format_api_cost_cny(1378.72), "¥1379");

        assert_eq!(summary.today.total(), 102_000);
        assert_eq!(summary.last_7d.total(), 102_000 + 205_000);
        assert_eq!(summary.current_session.total(), 148_000);

        // Ranked descending by total token usage -> sess-2-unlisted (205k) before sess-1 (148k)
        assert_eq!(summary.per_session[0].session_id, "sess-2-unlisted");
        assert_eq!(summary.per_session[1].session_id, "sess-1");

        assert_eq!(format_token_compact(950), "950");
        assert_eq!(format_token_compact(8_500), "8.5k");
        assert_eq!(format_token_compact(128_400), "128k");
        assert_eq!(format_token_compact(12_340_000), "12.3M");
        assert_eq!(format_token_compact(1_250_000_000), "1.25B");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn skill_frontmatter_discovery_and_agy_command_fallback_work() {
        let base = std::env::temp_dir().join(format!(
            "antigravity_skill_scan_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let ws_skills = base.join("ws/.agents/skills");
        let global_skills = base.join("global/skills");
        fs::create_dir_all(ws_skills.join("ffmpeg-skill")).unwrap();
        fs::create_dir_all(global_skills.join("ffmpeg-skill")).unwrap();
        fs::create_dir_all(global_skills.join("story-studio")).unwrap();
        fs::create_dir_all(global_skills.join("hidden-dir-no-md")).unwrap();

        fs::write(
            ws_skills.join("ffmpeg-skill/SKILL.md"),
            "---\nname: ffmpeg-skill\ndescription: >-\n  Workspace override\n  for video processing.\n---\n",
        )
        .unwrap();
        fs::write(
            global_skills.join("ffmpeg-skill/SKILL.md"),
            "---\nname: ffmpeg-skill\ndescription: Global lower-priority description\n---\n",
        )
        .unwrap();
        fs::write(
            global_skills.join("story-studio/SKILL.md"),
            "---\nname: \"story-studio\"\ndescription: \"历史与真实人物故事中文内容制作\"\n---\n",
        )
        .unwrap();

        let skills = discover_installed_skills_from_dirs(&[ws_skills, global_skills]);
        assert_eq!(skills.len(), 2);
        assert_eq!(skills[0].name, "ffmpeg-skill");
        assert_eq!(
            skills[0].description,
            "Workspace override for video processing."
        );
        assert_eq!(skills[1].name, "story-studio");
        assert_eq!(skills[1].description, "历史与真实人物故事中文内容制作");

        // Empty response with command payload synthesizes clean fallback message
        let ev = parse_stream_json_line(
            r#"{"event":"result","result":{"conversation_id":"","status":"SUCCESS","response":"","command":{"name":"agents","data":{"agents":[]}}}}"#,
        )
        .expect("result event parsed");
        match ev {
            StreamJsonEvent::Result {
                status_ok,
                response,
                ..
            } => {
                assert!(status_ok);
                assert_eq!(
                    response.as_deref(),
                    Some("当前未配置自定义子智能体（/agents 为空）。")
                );
            }
            _ => panic!("expected Result event"),
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn discover_categorized_skills_from_roots_groups_builtin_third_party_and_workspace() {
        let base = std::env::temp_dir().join(format!(
            "ratatui-anticli-categorized-skills-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let builtin_dir = base.join("builtin/skills");
        let third_party_dir = base.join("config/skills");
        let external_repo = base.join("external/blender-skills");
        let external_pkg = external_repo.join("skills/blender-core");
        let hyper_pkg = base.join("npm/node_modules/hyperframes");
        let hyper_skill = hyper_pkg.join("dist/skills/hyperframes");
        let ws_dir = base.join("workspace/.agents/skills");
        let lock_file = base.join(".skill-lock.json");

        fs::create_dir_all(builtin_dir.join("run-workflow")).unwrap();
        fs::create_dir_all(third_party_dir.join("story-studio/.git")).unwrap();
        fs::create_dir_all(third_party_dir.join("modern-web-guidance")).unwrap();
        fs::create_dir_all(third_party_dir.join("gflow-cli")).unwrap();
        fs::create_dir_all(external_repo.join(".git")).unwrap();
        fs::create_dir_all(&external_pkg).unwrap();
        fs::create_dir_all(&hyper_skill).unwrap();
        fs::create_dir_all(ws_dir.join("repo-helper")).unwrap();

        fs::write(
            external_repo.join(".git/config"),
            "[remote \"origin\"]\n\turl = https://github.com/EL4CTEO/blender-skills.git\n",
        )
        .unwrap();
        fs::write(
            third_party_dir.join("story-studio/.git/config"),
            "[remote \"origin\"]\n\turl = git@github.com:konlu/story-studio.git\n",
        )
        .unwrap();
        fs::write(
            hyper_pkg.join("package.json"),
            r#"{"name":"hyperframes","repository":{"type":"git","url":"https://github.com/heygen-com/hyperframes"}}"#,
        )
        .unwrap();
        fs::write(
            &lock_file,
            r#"{"version":3,"skills":{"modern-web-guidance":{"source":"GoogleChrome/modern-web-guidance","sourceUrl":"https://github.com/GoogleChrome/modern-web-guidance.git"}}}"#,
        )
        .unwrap();

        fs::write(
            builtin_dir.join("run-workflow/SKILL.md"),
            "---\nname: run-workflow\ndescription: Built-in multi-agent workflow orchestrator.\n---\n",
        )
        .unwrap();
        fs::write(
            third_party_dir.join("story-studio/SKILL.md"),
            "---\nname: story-studio\ndescription: 历史与真实人物故事的中文内容制作。\n---\n",
        )
        .unwrap();
        fs::write(
            third_party_dir.join("modern-web-guidance/SKILL.md"),
            "---\nname: modern-web-guidance\ndescription: Modern web guidance.\n---\n",
        )
        .unwrap();
        fs::write(
            third_party_dir.join("gflow-cli/SKILL.md"),
            "---\nname: gflow-cli\ndescription: Install with uv tool install gflow-cli (https://github.com/ffroliva/gflow-cli).\n---\n",
        )
        .unwrap();
        fs::write(
            external_pkg.join("SKILL.md"),
            "---\nname: blender-core\ndescription: Foundation for Blender 5.x bpy workflows.\n---\n",
        )
        .unwrap();
        fs::write(
            hyper_skill.join("SKILL.md"),
            "---\nname: hyperframes\ndescription: Render HTML to video.\n---\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&external_pkg, third_party_dir.join("blender-core"))
                .unwrap();
            std::os::unix::fs::symlink(&hyper_skill, third_party_dir.join("hyperframes")).unwrap();
        }
        fs::write(
            ws_dir.join("repo-helper/SKILL.md"),
            "---\nname: repo-helper\ndescription: Project-specific test skill.\n---\n",
        )
        .unwrap();

        let entries = discover_categorized_skills_from_roots_with_locks(
            Some(&builtin_dir),
            Some(&third_party_dir),
            &[ws_dir],
            &[lock_file],
        );
        let find_repo = |name: &str| -> String {
            entries
                .iter()
                .find(|e| e.name == name)
                .map(|e| e.repo_group.clone())
                .unwrap_or_default()
        };
        assert_eq!(find_repo("run-workflow"), "官方自带");
        assert_eq!(find_repo("story-studio"), "konlu/story-studio");
        assert_eq!(
            find_repo("modern-web-guidance"),
            "GoogleChrome/modern-web-guidance"
        );
        assert_eq!(find_repo("gflow-cli"), "ffroliva/gflow-cli");
        assert_eq!(find_repo("repo-helper"), "当前工作区");
        #[cfg(unix)]
        {
            assert_eq!(find_repo("blender-core"), "EL4CTEO/blender-skills");
            assert_eq!(find_repo("hyperframes"), "heygen-com/hyperframes");
        }

        // Custom outline labels JSON roundtrip stays hermetic under temp_dir
        let labels_path = base.join("ratatui_outline_labels.json");
        let mut labels: HashMap<String, HashMap<usize, String>> = HashMap::new();
        labels
            .entry("sess-1".into())
            .or_default()
            .insert(0, "自定义大纲一".into());
        save_custom_outline_labels_to_path(&labels_path, &labels).unwrap();
        let reloaded = load_custom_outline_labels_from_path(&labels_path);
        assert_eq!(
            reloaded
                .get("sess-1")
                .and_then(|m| m.get(&0))
                .map(String::as_str),
            Some("自定义大纲一")
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn compact_checkpoint_prevents_retry_spam_and_renders_clean_transcript() {
        use std::os::unix::fs::PermissionsExt;

        // Helper predicates handle edge cases safely (including multi-byte UTF-8 and prefixes)
        assert!(is_compact_slash_prompt("/compact"));
        assert!(is_compact_slash_prompt("/compact 保留主题细节"));
        assert!(is_compact_slash_prompt("  /COMPACT\n继续"));
        assert!(!is_compact_slash_prompt("/compact-foo"));
        assert!(!is_compact_slash_prompt("帮我说明/compact"));
        assert!(!is_compact_slash_prompt("你好世界你好世界"));
        assert_eq!(max_transient_attempts_for_prompt("/compact"), 1);
        assert_eq!(max_transient_attempts_for_prompt("/schedule"), 1);
        assert_eq!(
            max_transient_attempts_for_prompt("请排查问题"),
            MAX_AGY_TRANSIENT_ATTEMPTS
        );

        let ev_compact = parse_stream_json_line(
            r#"{"event":"result","result":{"conversation_id":"","status":"SUCCESS","response":"","command":{"name":"compact","data":{}}}}"#,
        )
        .expect("compact result event parsed");
        match ev_compact {
            StreamJsonEvent::Result {
                status_ok,
                response,
                ..
            } => {
                assert!(status_ok);
                assert_eq!(response.as_deref(), Some(COMPACT_CHECKPOINT_DONE_REPLY));
            }
            _ => panic!("expected Result event"),
        }

        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_compact_checkpoint_test_{uniq}"));
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();

        let conv_ckpt = "conv-compact-ckpt";
        let conv_early_eof = "conv-compact-early-eof";
        let conv_auto_ckpt = "conv-normal-autockpt";

        let prior = concat!(
            r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-11-17T09:00:00Z","content":"<USER_REQUEST>\nold ask\n</USER_REQUEST>"}"#,
            "\n",
            r#"{"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-17T09:01:00Z","input_tokens":10000,"cache_read_tokens":200000,"output_tokens":500,"content":"old answer"}"#,
            "\n"
        );
        for cid in [conv_ckpt, conv_early_eof, conv_auto_ckpt] {
            let log_dir = base.join("brain").join(cid).join(".system_generated/logs");
            fs::create_dir_all(&log_dir).unwrap();
            fs::write(log_dir.join("transcript.jsonl"), prior).unwrap();
        }

        let inv_a = base.join("inv_a.txt");
        let inv_b = base.join("inv_b.txt");
        let inv_c = base.join("inv_c.txt");
        let mock_bin = base.join("mock_agy_compact.py");

        let template = r##"#!/usr/bin/env python3
import json, os, sys
raw = sys.stdin.readline().strip()
msg = json.loads(raw)
prompt = msg["message"]["content"]

base_dir = "__BASE_DIR__"
def tpath(cid):
    return os.path.join(base_dir, "brain", cid, ".system_generated", "logs", "transcript.jsonl")

def record_attempt(path):
    cnt = 0
    if os.path.exists(path):
        with open(path, "r", encoding="utf-8") as f:
            cnt = len(f.readlines())
    with open(path, "a", encoding="utf-8") as f:
        f.write("attempt\n")
    return cnt

if prompt == "/compact":
    record_attempt("__INV_A__")
    with open(tpath("__CONV_CKPT__"), "a", encoding="utf-8") as tf:
        tf.write(json.dumps({
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-11-17T09:08:34Z",
            "content": "<USER_REQUEST>\n/compact\n</USER_REQUEST>"
        }) + "\n")
        tf.write(json.dumps({
            "source": "SYSTEM",
            "type": "CHECKPOINT",
            "status": "DONE",
            "created_at": "2026-11-17T09:08:34Z",
            "input_tokens": 268258,
            "cache_read_tokens": 0,
            "output_tokens": 4076,
            "content": "# Resuming from a compaction\nsummary"
        }) + "\n")
    print(json.dumps({
        "event": "result",
        "result": {
            "conversation_id": "__CONV_CKPT__",
            "status": "ERROR",
            "response": "",
            "error": 'API error (attempt 2): request failed: Post "https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse": Post "https://oauth2.googleapis.com/token": EOF',
            "finished_reason": "error"
        }
    }), flush=True)
    sys.exit(1)

elif prompt.startswith("/compact "):
    record_attempt("__INV_B__")
    print(json.dumps({
        "event": "result",
        "result": {
            "conversation_id": "__CONV_EARLY__",
            "status": "ERROR",
            "response": "",
            "error": 'Post "https://oauth2.googleapis.com/token": EOF',
            "finished_reason": "error"
        }
    }), flush=True)
    sys.exit(1)

else:
    idx = record_attempt("__INV_C__")
    tp = tpath("__CONV_AUTO__")
    if idx == 0:
        with open(tp, "a", encoding="utf-8") as tf:
            tf.write(json.dumps({
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-11-17T09:10:00Z",
                "content": "<USER_REQUEST>\n" + prompt + "\n</USER_REQUEST>"
            }) + "\n")
            tf.write(json.dumps({
                "source": "SYSTEM",
                "type": "CHECKPOINT",
                "status": "DONE",
                "created_at": "2026-11-17T09:10:01Z",
                "input_tokens": 120000,
                "cache_read_tokens": 0,
                "output_tokens": 3500,
                "content": "# Resuming from automatic compaction"
            }) + "\n")
        print(json.dumps({
            "event": "result",
            "result": {
                "conversation_id": "__CONV_AUTO__",
                "status": "ERROR",
                "response": "",
                "error": 'Post "https://oauth2.googleapis.com/token": EOF',
                "finished_reason": "error"
            }
        }), flush=True)
        sys.exit(1)
    with open(tp, "a", encoding="utf-8") as tf:
        tf.write(json.dumps({
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-11-17T09:10:05Z",
            "input_tokens": 18000,
            "cache_read_tokens": 0,
            "output_tokens": 420,
            "content": "排查结论已完成",
            "tool_calls": []
        }) + "\n")
    print(json.dumps({
        "event": "result",
        "result": {
            "conversation_id": "__CONV_AUTO__",
            "status": "OK",
            "response": "排查结论已完成",
            "finished_reason": "stop"
        }
    }), flush=True)
"##;
        let script = template
            .replace("__BASE_DIR__", &base.to_string_lossy())
            .replace("__INV_A__", &inv_a.to_string_lossy())
            .replace("__INV_B__", &inv_b.to_string_lossy())
            .replace("__INV_C__", &inv_c.to_string_lossy())
            .replace("__CONV_CKPT__", conv_ckpt)
            .replace("__CONV_EARLY__", conv_early_eof)
            .replace("__CONV_AUTO__", conv_auto_ckpt);
        fs::write(&mock_bin, script).unwrap();
        let mut perms = fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_bin, perms).unwrap();

        for cid in [conv_ckpt, conv_early_eof, conv_auto_ckpt] {
            evict_persistent_agy_worker(cid);
        }

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let child_slot: TurnChildSlot = Arc::new(Mutex::new(None));
        let ws_str = ws.to_string_lossy().into_owned();

        // Scenario A: `/compact` writes CHECKPOINT DONE then hits oauth2 EOF -> succeeds in 1 attempt, no retry
        let out_a = run_agy_turn_cancellable_in_dir(
            AgyTurnRequest {
                requested_session_id: conv_ckpt.into(),
                workspace_dir: ws_str.clone(),
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "/compact".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[10, 10],
            false,
            Some(&base),
            Arc::clone(&cancel_flag),
            Arc::clone(&child_slot),
        );
        assert!(
            out_a.error_message.is_none(),
            "err_a: {:?}",
            out_a.error_message
        );
        assert_eq!(
            out_a.response_text.as_deref(),
            Some(COMPACT_CHECKPOINT_DONE_REPLY)
        );
        assert_eq!(
            fs::read_to_string(&inv_a).unwrap().lines().count(),
            1,
            "/compact after CHECKPOINT must execute only once"
        );

        // Scenario B: `/compact <args>` hits EOF before CHECKPOINT -> still capped at 1 attempt (never replays 5x)
        let out_b = run_agy_turn_cancellable_in_dir(
            AgyTurnRequest {
                requested_session_id: conv_early_eof.into(),
                workspace_dir: ws_str.clone(),
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "/compact 保留主题细节".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[10, 10],
            false,
            Some(&base),
            Arc::clone(&cancel_flag),
            Arc::clone(&child_slot),
        );
        assert_eq!(
            fs::read_to_string(&inv_b).unwrap().lines().count(),
            1,
            "/compact EOF before CHECKPOINT must NOT retry"
        );
        let err_b = out_b
            .error_message
            .expect("scenario B should surface friendly error");
        assert!(err_b.contains("执行 1 次"), "err_b={err_b}");

        // Scenario C: normal prompt hits mid-turn auto-compaction CHECKPOINT then EOF -> STILL retries and succeeds
        let out_c = run_agy_turn_cancellable_in_dir(
            AgyTurnRequest {
                requested_session_id: conv_auto_ckpt.into(),
                workspace_dir: ws_str.clone(),
                model_display: "Gemini 4 Hydrogen (High)".into(),
                exec_mode: ExecutionMode::Plan,
                prompt: "帮我排查问题".into(),
                custom_title: None,
                orchestrator_settings_json: None,
            },
            &mock_bin,
            &[10, 10],
            false,
            Some(&base),
            cancel_flag,
            child_slot,
        );
        assert!(
            out_c.error_message.is_none(),
            "err_c: {:?}",
            out_c.error_message
        );
        assert_eq!(out_c.response_text.as_deref(), Some("排查结论已完成"));
        assert_eq!(
            fs::read_to_string(&inv_c).unwrap().lines().count(),
            2,
            "normal prompt with mid-turn auto CHECKPOINT must still retry"
        );

        // Scenario D: load_session_transcript_in_dir resolves `/compact` + CHECKPOINT DONE cleanly
        let sess = SessionItem {
            id: conv_ckpt.into(),
            title: "Compact Test".into(),
            preview: String::new(),
            workspace: ws_str,
            updated_at: "2026-11-17 17:08".into(),
        };
        let tr = load_session_transcript_in_dir(Some(&base), &sess, "Gemini 4 Hydrogen (High)");
        assert!(
            !tr.is_turn_pending,
            "/compact after CHECKPOINT DONE must not stay pending"
        );
        assert_eq!(tr.context_tokens, 4076);
        let last_msg = tr
            .messages
            .last()
            .expect("compact turn assistant confirmation");
        assert_eq!(last_msg.role, MessageRole::Assistant);
        assert_eq!(last_msg.content, COMPACT_CHECKPOINT_DONE_REPLY);
        assert_eq!(
            crate::markdown::summarize_turn_for_outline("/compact", Some(&last_msg.content), 24),
            "上下文压缩检查点"
        );

        for cid in [conv_ckpt, conv_early_eof, conv_auto_ckpt] {
            evict_persistent_agy_worker(cid);
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn fx_rates_parsing_caching_formatting_and_subagent_token_rollup_work() {
        // 1. Parse open.er-api.com CNY JSON & format ¥100 amounts
        let er_json = r#"{
            "result": "success",
            "base_code": "CNY",
            "rates": {
                "USD": 0.149718,
                "JPY": 23.896499,
                "AUD": 0.222178,
                "TRY": 7.518797,
                "ARS": 232.012795
            }
        }"#;
        let snap1 = parse_cny_fx_json(er_json, 1_794_873_751).expect("parse er-api JSON");
        assert_eq!(format_cny_100_amount(snap1.usd), "14.97");
        assert_eq!(format_cny_100_amount(snap1.jpy), "2,390");
        assert_eq!(format_cny_100_amount(snap1.aud), "22.22");
        assert_eq!(format_cny_100_amount(snap1.try_rate), "751.9");
        assert_eq!(format_cny_100_amount(snap1.ars), "23,201");
        assert_eq!(format_cny_100_amount(0.0), "--");
        assert_eq!(format_foreign_100_to_cny(snap1.usd), "¥667.9");
        assert_eq!(format_foreign_100_to_cny(snap1.jpy), "¥4.18");
        assert_eq!(format_foreign_100_to_cny(snap1.aud), "¥450.1");
        assert_eq!(format_foreign_100_to_cny(snap1.try_rate), "¥13.30");
        assert_eq!(format_foreign_100_to_cny(snap1.ars), "¥0.431");
        assert_eq!(format_foreign_100_to_cny(0.0), "--");

        // 2. Parse jsdelivr fawazahmed0 currency-api fallback JSON
        let jsdelivr_json = r#"{
            "date": "2026-11-17",
            "cny": {
                "usd": 0.15,
                "jpy": 24.0,
                "aud": 0.22,
                "try": 7.5,
                "ars": 231.5
            }
        }"#;
        let snap2 = parse_cny_fx_json(jsdelivr_json, 1_794_900_000).expect("parse jsdelivr JSON");
        assert_eq!(format_cny_100_amount(snap2.usd), "15.00");
        assert_eq!(format_cny_100_amount(snap2.jpy), "2,400");
        assert!(parse_cny_fx_json(r#"{"rates":{"USD":0.0}}"#, 10).is_none());

        // 3. Cache roundtrip + subagent token rollup into parent session
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_fx_and_rollup_test_{uniq}"));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let cache_file = base.join("ratatui_fx_cache.json");
        save_fx_rates_cache_to_path(&cache_file, &snap1).unwrap();
        let loaded = load_fx_rates_cache_from_path(&cache_file).expect("load fx cache");
        assert_eq!(loaded, snap1);

        let db_path = base.join("conversation_summaries.db");
        {
            let conn = create_test_summaries_db(&db_path);
            insert_test_summary_row(&conn, "parent-main", "主会话", "file:///tmp/ws", "");
            conn.execute(
                "INSERT INTO conversation_summaries (
                    conversation_id, title, preview, step_count,
                    last_modified_time, workspace_uris, status, source,
                    project_id, agent_name, parent_conversation_id, nesting_depth
                 ) VALUES (
                    'subagent-img', '', '', 6,
                    '2026-11-17T10:00:00Z', '[\"file:///tmp/ws\"]', 'DONE', '',
                    '', 'image-generator', 'parent-main', 1
                 )",
                [],
            )
            .unwrap();
        }

        let p_logs = base.join("brain/parent-main/.system_generated/logs");
        let c_logs = base.join("brain/subagent-img/.system_generated/logs");
        fs::create_dir_all(&p_logs).unwrap();
        fs::create_dir_all(&c_logs).unwrap();
        fs::write(
            p_logs.join("transcript.jsonl"),
            r#"{"created_at":"2026-11-16T08:00:00Z","input_tokens":10000,"cache_read_tokens":80000,"output_tokens":2000}"#,
        )
        .unwrap();
        fs::write(
            c_logs.join("transcript.jsonl"),
            r#"{"created_at":"2026-11-17T08:00:00Z","input_tokens":5000,"cache_read_tokens":30000,"output_tokens":1000}"#,
        )
        .unwrap();

        let sessions = vec![SessionItem {
            id: "parent-main".into(),
            title: "主会话".into(),
            preview: String::new(),
            workspace: "/tmp/ws".into(),
            updated_at: "2026-11-17 10:00:00".into(),
        }];
        let summary = collect_token_usage_summary_in_dir(
            &base,
            &sessions,
            Some("parent-main"),
            "2026-11-17",
            "2026-11-11",
        );

        // Subagent tokens (36k) rolled into parent-main (92k) -> 128k, single ranked entry
        assert_eq!(summary.session_count, 1);
        assert_eq!(summary.per_session.len(), 1);
        assert_eq!(summary.per_session[0].session_id, "parent-main");
        assert_eq!(summary.per_session[0].totals.total(), 128_000);
        assert_eq!(summary.current_session.total(), 128_000);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn live_turn_activity_extracts_cli_checklist_tool_steps_results_and_subagents() {
        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_live_steps_test_{uniq}"));
        let _ = fs::remove_dir_all(&base);
        let sid = "sess-main-live";
        let logs = base.join("brain").join(sid).join(".system_generated/logs");
        fs::create_dir_all(&logs).unwrap();

        let tlines = [
            r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\n实现执行步骤面板\n</USER_REQUEST>"}"#,
            r#"{"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","thinking":"先检查 ui.rs 中的等待卡片宽度与边框对齐","content":"正在核查等待区渲染代码。","tool_calls":[{"name":"update_steps","args":{"steps":"[{\"status\":\"done\",\"title\":\"解析 transcript 步骤\"},{\"status\":\"in_progress\",\"title\":\"渲染执行步骤卡片\"},{\"status\":\"pending\",\"title\":\"运行单测验证\"}]"}},{"name":"read_file","args":{"Path":"\"/tmp/proj/src/ui.rs\"","StartLine":"2610","EndLine":"2735"}},{"name":"edit_file","args":{"Path":"\"/tmp/proj/src/app.rs\""}},{"name":"run_command","args":{"toolSummary":"\"Run unit tests\""}}]}"#,
            r#"{"source":"MODEL","type":"GENERIC","status":"DONE","content":"OK"}"#,
            r#"{"source":"MODEL","type":"GENERIC","status":"DONE","content":"Showing lines 2610-2735 of 6904"}"#,
            r#"{"source":"MODEL","type":"GENERIC","status":"DONE","content":"Made 1 replacement in /tmp/proj/src/app.rs starting at line 10 (+2/-1 lines)."}"#,
            r#"{"source":"MODEL","type":"GENERIC","status":"DONE","content":"Command exited with code 0.\n88 passed"}"#,
            r#"{"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"run_command","args":{"toolSummary":"\"Clippy check\""}},{"name":"run_command","args":{"toolSummary":"\"Release build\""}}]}"#,
            r#"{"source":"MODEL","type":"GENERIC","status":"DONE","content":"Command exited with code 101.\nerror"}"#,
            r#"{"source":"MODEL","type":"GENERIC","status":"RUNNING","content":"Tool is running as a background task with task id: task-9"}"#,
        ]
        .join("\n");
        fs::write(logs.join("transcript.jsonl"), tlines).unwrap();

        let db_path = base.join("conversation_summaries.db");
        {
            let conn = create_test_summaries_db(&db_path);
            insert_test_summary_row(&conn, sid, "主工作会话", "file:///tmp/ws", "");
            conn.execute(
                "INSERT INTO conversation_summaries (
                    conversation_id, title, preview, step_count,
                    last_modified_time, workspace_uris, status, source,
                    project_id, agent_name, parent_conversation_id, nesting_depth
                 ) VALUES (
                    'sub-research', '', '', 7,
                    '2026-11-17T18:30:00Z', '[\"file:///tmp/ws\"]', 'DONE', '',
                    '', 'research', ?1, 1
                 )",
                params![sid],
            )
            .unwrap();
        }

        let act = extract_live_turn_activity_in_dir(
            &base,
            sid,
            "实现执行步骤面板",
            ExecutionMode::Auto,
            12,
        );
        assert_eq!(act.signature, (9, 7));
        assert_eq!(act.total_tool_count, 5);
        assert_eq!(act.checklist.len(), 3);
        assert_eq!(act.checklist[0].state, LiveStepState::Done);
        assert_eq!(act.checklist[1].state, LiveStepState::Running);
        assert_eq!(act.checklist[1].title, "渲染执行步骤卡片");
        assert_eq!(act.checklist[2].state, LiveStepState::Pending);

        assert_eq!(act.tool_steps.len(), 5);
        assert_eq!(act.tool_steps[0].tool_label, "Read");
        assert_eq!(act.tool_steps[0].detail, "src/ui.rs (L2610-L2735)");
        assert_eq!(act.tool_steps[0].state, LiveStepState::Done);

        assert_eq!(act.tool_steps[1].tool_label, "Edit");
        assert_eq!(act.tool_steps[1].detail, "src/app.rs");
        assert_eq!(act.tool_steps[1].result_note.as_deref(), Some("已替换"));

        assert_eq!(act.tool_steps[2].tool_label, "Bash");
        assert_eq!(act.tool_steps[2].detail, "Run unit tests");
        assert_eq!(act.tool_steps[2].state, LiveStepState::Done);
        assert_eq!(act.tool_steps[2].result_note.as_deref(), Some("exit 0"));

        assert_eq!(act.tool_steps[3].tool_label, "Bash");
        assert_eq!(act.tool_steps[3].state, LiveStepState::Failed);
        assert_eq!(act.tool_steps[3].result_note.as_deref(), Some("exit 101"));

        assert_eq!(act.tool_steps[4].tool_label, "Bash");
        assert_eq!(act.tool_steps[4].state, LiveStepState::Running);
        assert_eq!(act.tool_steps[4].result_note.as_deref(), Some("后台运行中"));

        assert!(act.latest_thinking.contains("排版") || act.latest_thinking.contains("ui.rs"));
        assert_eq!(act.latest_commentary, "正在核查等待区渲染代码。");
        assert_eq!(act.subagent_notes, vec!["research(7步)".to_string()]);
        assert!(act.local_progress.contains("子智能体已推进 7 步"));

        // Legacy companion identity parser remains intact for historical session filtering
        let agents_dir = base.join("custom_agents");
        fs::create_dir_all(&agents_dir).unwrap();
        fs::write(
            agents_dir.join("xiao-kui.md"),
            "---\nname: xiao-kui\ndescription: 自定义\nsubagent: true\nmainAgent: true\n---\n<!-- nickname: 小葵 -->\n",
        )
        .unwrap();
        assert_eq!(
            resolve_companion_agent_identity_in_dir(&agents_dir),
            ("xiao-kui".to_string(), "小葵".to_string())
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parse_agy_models_output_handles_spinner_json_and_dynamic_slugs() {
        let raw = "\r⠋ Fetching available models...\r⠙ Fetching available models...\r{\"conversation_id\":\"\",\"status\":\"SUCCESS\",\"response\":\"gemini-4-neon-high\\tGemini 4 Neon (High)\\n\",\"command\":{\"name\":\"models\",\"data\":{\"models\":[{\"id\":\"gemini-4-neon-high\",\"label\":\"Gemini 4 Neon (High)\"},{\"id\":\"gemini-4-neon-xhigh\",\"label\":\"Gemini 4 Neon (XHigh)\"},{\"id\":\"gemini-4-neon-medium\",\"label\":\"Gemini 4 Neon (Medium)\"},{\"id\":\"gemini-4-neon-low\",\"label\":\"Gemini 4 Neon (Low)\"},{\"id\":\"gemini-pro-orchestrator-neon\",\"label\":\"Orchestrator (Neon)\"},{\"id\":\"gemini-pro-orchestrator\",\"label\":\"Orchestrator (Carbon)\"},{\"id\":\"gemini-5-ultra-max\",\"label\":\"Gemini 5 Ultra (Max)\"}]}}}\n";
        let discovered = parse_agy_models_output(raw);
        assert_eq!(discovered.len(), 7);
        assert_eq!(
            model_display_to_agy_slug_with_discovered(&discovered, "Gemini 5 Ultra (Max)")
                .as_deref(),
            Some("gemini-5-ultra-max")
        );
        assert_eq!(
            model_display_to_agy_slug_with_discovered(&discovered, "Orchestrator (Neon)")
                .as_deref(),
            Some("gemini-pro-orchestrator-neon")
        );
        assert!(uses_gemini_quota("Orchestrator (Neon)"));
        assert!(uses_gemini_quota("Gemini 4 Neon (High)"));

        let catalog = build_model_catalog_with_discovered(
            &discovered,
            "Gemini 4 Neon (High)",
            "Gemini 4 Neon (High)",
        );
        let neon = catalog
            .iter()
            .find(|c| c.family == "Gemini 4 Neon")
            .expect("Gemini 4 Neon family");
        assert_eq!(neon.tiers, vec!["Low", "Medium", "High", "XHigh"]);
        assert_eq!(
            neon.compose_name(neon.default_tier_idx),
            "Gemini 4 Neon (High)"
        );

        let ultra = catalog
            .iter()
            .find(|c| c.family == "Gemini 5 Ultra")
            .expect("future model family auto-discovered");
        assert!(!ultra.has_multi_tiers);
        assert_eq!(ultra.compose_name(0), "Gemini 5 Ultra (Max)");
    }

    #[test]
    fn mock_agy_version_and_update_pipeline_refreshes_version_and_models() {
        use std::os::unix::fs::PermissionsExt;

        let base =
            std::env::temp_dir().join(format!("antigravity_mock_update_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let ver_file = base.join("version.txt");
        fs::write(&ver_file, "1.5.12\n").unwrap();

        let mock_bin = base.join("agy");
        let script = r#"#!/usr/bin/env python3
import json, pathlib, sys
ver_file = pathlib.Path(__file__).parent / "version.txt"
args = sys.argv[1:]
if args == ["--version"]:
    print(ver_file.read_text().strip())
elif args == ["update"]:
    ver_file.write_text("1.5.13\n")
    sys.stdout.write("\r⠋ Checking updates...\r\x1b[32m✓ Updated agy 1.5.12 -> 1.5.13\x1b[0m\n")
elif args == ["--output-format", "json", "models"]:
    payload = {
        "status": "SUCCESS",
        "command": {
            "name": "models",
            "data": {
                "models": [
                    {"id": "gemini-4-neon-high", "label": "Gemini 4 Neon (High)"},
                    {"id": "gemini-5-preview-high", "label": "Gemini 5 Preview (High)"}
                ]
            }
        }
    }
    sys.stdout.write("\r⠋ Fetching available models...\r" + json.dumps(payload) + "\n")
else:
    sys.stderr.write(f"unexpected args: {args}\n")
    sys.exit(2)
"#;
        fs::write(&mock_bin, script).unwrap();
        let mut perms = fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_bin, perms).unwrap();

        assert_eq!(
            detect_agy_version_with_bin(&mock_bin).as_deref(),
            Some("1.5.12")
        );

        let outcome = run_agy_update_with_bin(&mock_bin);
        assert!(outcome.ok, "detail={}", outcome.detail_message);
        assert_eq!(outcome.old_version.as_deref(), Some("1.5.12"));
        assert_eq!(outcome.new_version.as_deref(), Some("1.5.13"));
        assert_eq!(outcome.models_synced, 2);
        assert!(
            outcome.toast_text.contains("v1.5.13"),
            "toast={}",
            outcome.toast_text
        );
        assert!(
            outcome
                .detail_message
                .contains("Updated agy 1.5.12 -> 1.5.13")
        );
        assert!(!outcome.detail_message.contains('\x1b'));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn recovers_zero_step_transcript_session_and_persists_created_sessions() {
        let base = std::env::temp_dir().join(format!(
            "antigravity_recover_zero_step_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let db_path = base.join("conversation_summaries.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id text,
                title text NOT NULL DEFAULT '',
                preview text NOT NULL DEFAULT '',
                step_count integer NOT NULL DEFAULT 0,
                last_modified_time datetime NOT NULL,
                workspace_uris text NOT NULL,
                status text NOT NULL DEFAULT '',
                source text NOT NULL DEFAULT '',
                project_id text NOT NULL DEFAULT '',
                agent_name text NOT NULL DEFAULT '',
                parent_conversation_id text NOT NULL DEFAULT '',
                nesting_depth integer NOT NULL DEFAULT 0,
                battle_id text NOT NULL DEFAULT '',
                winning_conversation_id text NOT NULL DEFAULT '',
                not_fully_idle numeric NOT NULL DEFAULT false,
                killed numeric NOT NULL DEFAULT false,
                last_user_input_time datetime NOT NULL,
                last_user_input_step_index integer NOT NULL DEFAULT -1,
                app_data_dir text NOT NULL DEFAULT '',
                group_id text NOT NULL DEFAULT '',
                PRIMARY KEY (conversation_id)
            );",
        )
        .unwrap();

        let sid_vanished = "16fb5158-3d4c-453e-a7d1-3ecf007d8e04";
        let sid_empty_sys = "575818e5-8cbf-412a-8584-4731ed50102a";
        let ws_uri = encode_workspace_uris_json("/workspace/示例项目");
        conn.execute(
            "INSERT INTO conversation_summaries (conversation_id, title, step_count, last_modified_time, workspace_uris, source, last_user_input_time)
             VALUES (?1, '', 0, '0001-01-01 00:00:00+00:00', ?2, '', '0001-01-01 00:00:00+00:00')",
            params![sid_vanished, ws_uri],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries (conversation_id, title, step_count, last_modified_time, workspace_uris, source, last_user_input_time)
             VALUES (?1, '', 0, '0001-01-01 00:00:00+00:00', ?2, '', '0001-01-01 00:00:00+00:00')",
            params![sid_empty_sys, encode_workspace_uris_json("/tmp")],
        )
        .unwrap();
        drop(conn);

        // Put non-empty transcript on disk + custom title `"示例"` for the zeroed row
        let tx_dir = base
            .join("brain")
            .join(sid_vanished)
            .join(".system_generated/logs");
        fs::create_dir_all(&tx_dir).unwrap();
        fs::write(
            tx_dir.join("transcript.jsonl"),
            "{\"type\":\"USER_INPUT\",\"created_at\":\"2026-11-20T10:34:58Z\"}\n{\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"2026-11-20T10:46:51Z\"}\n",
        )
        .unwrap();
        let mut custom = BTreeMap::new();
        custom.insert(sid_vanished.to_string(), "示例".to_string());
        save_custom_session_titles_in_dir(&base, &custom).unwrap();

        // Also test creating a new session, then externally deleting its SQLite row before first message
        let created = create_session_in_dir(&base, "/workspace/示例项目", "新会话 2").unwrap();
        {
            let rw = Connection::open(&db_path).unwrap();
            rw.execute(
                "DELETE FROM conversation_summaries WHERE conversation_id = ?1",
                params![created.id],
            )
            .unwrap();
        }

        let loaded = load_sessions_from_db_with_repairs(&db_path, true).unwrap();
        assert_eq!(
            loaded.len(),
            2,
            "expected vanished + recreated session: {loaded:?}"
        );
        let s_zx = loaded
            .iter()
            .find(|s| s.id == sid_vanished)
            .expect("vanished 示例 session must be recovered");
        assert_eq!(s_zx.title, "示例");
        assert!(!s_zx.updated_at.starts_with("0001-01-01"));
        assert!(
            loaded
                .iter()
                .any(|s| s.id == created.id && s.title == "新会话 2")
        );
        assert!(!loaded.iter().any(|s| s.id == sid_empty_sys));

        // SQLite row was repaired with real step_count (> 0) and restored created row
        let check_conn = Connection::open(&db_path).unwrap();
        let repaired_steps: i64 = check_conn
            .query_row(
                "SELECT step_count FROM conversation_summaries WHERE conversation_id = ?1",
                params![sid_vanished],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(repaired_steps, 2);
        drop(check_conn);

        // Deleting removes it from created manifest too
        delete_session_in_dir(&base, &created.id).unwrap();
        let after_del = load_sessions_from_db_with_repairs(&db_path, false).unwrap();
        assert_eq!(after_del.len(), 1);
        assert_eq!(after_del[0].id, sid_vanished);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn session_cli_args_and_default_terminal_spec_work() {
        assert_eq!(
            build_session_cli_args(Some("abc-123"), true),
            vec!["--conversation".to_string(), "abc-123".to_string()]
        );
        assert!(build_session_cli_args(Some("abc-123"), false).is_empty());
        assert!(build_session_cli_args(None, true).is_empty());

        let kde_cfg = r#"
[ColorEffects:Disabled]
Color=56,56,56

[General]
TerminalApplication=alacritty
font=LXGW WenKai,10,-1,5,50,0,0,0,0,0
"#;
        assert_eq!(
            parse_kde_default_terminal(kde_cfg).as_deref(),
            Some("alacritty")
        );
        assert_eq!(
            parse_kde_default_terminal("[Other]\nTerminalApplication=xterm"),
            None
        );

        let agy_bin = Path::new("/usr/local/bin/agy");
        let resume_args = vec!["--conversation".to_string(), "cid-9".to_string()];

        let (k_bin, k_args) =
            default_terminal_command_spec("konsole", "/tmp/ws", agy_bin, &resume_args);
        assert_eq!(k_bin, "konsole");
        assert_eq!(
            k_args,
            vec![
                "--workdir",
                "/tmp/ws",
                "-e",
                "/usr/local/bin/agy",
                "--conversation",
                "cid-9"
            ]
        );

        let (_, a_args) =
            default_terminal_command_spec("/usr/bin/alacritty", "/tmp/ws", agy_bin, &resume_args);
        assert_eq!(
            a_args,
            vec![
                "--working-directory",
                "/tmp/ws",
                "-e",
                "/usr/local/bin/agy",
                "--conversation",
                "cid-9"
            ]
        );

        let (_, xdg_args) =
            default_terminal_command_spec("xdg-terminal-exec", "/tmp/ws", agy_bin, &resume_args);
        assert_eq!(
            xdg_args,
            vec!["/usr/local/bin/agy", "--conversation", "cid-9"]
        );

        // Logged-in account parsing & recent log fallback
        let log_sample = "\
I1123 18:06:50.364866 1 server_oauth.go:221] applyAuthResult: email=first@example.com, authMethod=consumer
I1123 18:07:10.123456 1 server_oauth.go:226] OAuth: authenticated successfully as active.user@gmail.com
";
        assert_eq!(
            parse_logged_in_account_from_log(log_sample).as_deref(),
            Some("active.user@gmail.com")
        );
        assert_eq!(parse_logged_in_account_from_log("no auth info here"), None);

        let base = std::env::temp_dir().join(format!(
            "ratatui_anticli_account_detect_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let log_dir = base.join("log");
        fs::create_dir_all(&log_dir).unwrap();
        fs::write(base.join("cli.log"), "version check without auth\n").unwrap();
        fs::write(
            log_dir.join("cli-20261123_180000.log"),
            "I1123 18:00:00 1 server_oauth.go:221] applyAuthResult: email=fallback.user@gmail.com, authMethod=consumer\n",
        )
        .unwrap();
        assert_eq!(
            detect_logged_in_account_in_dir(&base).as_deref(),
            Some("fallback.user@gmail.com")
        );

        // Orchestrator settings.json round-trip preserving existing keys
        let settings_path = base.join("settings.json");
        fs::write(
            &settings_path,
            r#"{"model":"Orchestrator (Neon)","uiTheme":"light"}"#,
        )
        .unwrap();
        let initial_orch = load_orchestrator_config_from_path(&settings_path);
        assert_eq!(initial_orch.planner, "Gemini 4 Neon (High)");
        let custom_orch = OrchestratorConfig {
            planner: "Gemini 4 Neon (XHigh)".into(),
            executor: "Gemini 3.8 Flash (Medium)".into(),
        };
        save_orchestrator_config_to_path(&settings_path, &custom_orch).unwrap();
        let loaded_orch = load_orchestrator_config_from_path(&settings_path);
        assert_eq!(loaded_orch, custom_orch);
        let raw_saved = fs::read_to_string(&settings_path).unwrap();
        assert!(raw_saved.contains("\"uiTheme\": \"light\""));
        assert!(raw_saved.contains("\"planner\": \"Gemini 4 Neon (XHigh)\""));
        assert!(raw_saved.contains("\"executor\": \"Gemini 3.8 Flash (Medium)\""));
        let override_json = custom_orch.to_settings_override_json();
        assert!(override_json.contains("\"orchestrator\""));
        assert!(override_json.contains("\"Gemini 4 Neon (XHigh)\""));

        // Top config helpers materialize GEMINI.md / skills / HUMAN.md cleanly without overwriting existing content
        let cfg_dir = base.join("config");
        let rules_p = ensure_global_rules_in_dir(&cfg_dir).unwrap();
        let skills_p = ensure_global_skills_dir_in_dir(&cfg_dir).unwrap();
        let human_p = ensure_human_profile_in_dir(&cfg_dir).unwrap();
        assert!(rules_p.is_file());
        assert!(skills_p.is_dir());
        assert!(human_p.is_file());
        fs::write(&human_p, "# Custom Profile\n").unwrap();
        let human_p2 = ensure_human_profile_in_dir(&cfg_dir).unwrap();
        assert_eq!(fs::read_to_string(&human_p2).unwrap(), "# Custom Profile\n");

        // Collapsed workspaces persistence round-trip
        let collapsed_p = base.join("ratatui_collapsed_workspaces.json");
        assert!(read_collapsed_workspaces_from_path(&collapsed_p).is_empty());
        let mut collapsed_set = HashSet::new();
        collapsed_set.insert("/mnt/mydata/Antigravity".to_string());
        collapsed_set.insert("/workspace/示例项目".to_string());
        write_collapsed_workspaces_to_path(&collapsed_p, &collapsed_set).unwrap();
        let reloaded_collapsed = read_collapsed_workspaces_from_path(&collapsed_p);
        assert_eq!(reloaded_collapsed, collapsed_set);

        // Archived session IDs persistence round-trip
        let archived_p = base.join("ratatui_archived_sessions.json");
        assert!(read_archived_session_ids_from_path(&archived_p).is_empty());
        let mut archived_set = HashSet::new();
        archived_set.insert("sess-arch-1".to_string());
        archived_set.insert("sess-arch-2".to_string());
        write_archived_session_ids_to_path(&archived_p, &archived_set).unwrap();
        assert_eq!(
            read_archived_session_ids_from_path(&archived_p),
            archived_set
        );

        // ArchiveStore virtual folders + legacy array migration + normalization
        let mut store = read_archive_store_from_path(&archived_p);
        assert_eq!(store.archived_ids.len(), 2);
        assert!(store.folders.is_empty());
        assert!(store.session_folders.is_empty());

        store.folders = vec![
            "  工作归档  ".to_string(),
            "".to_string(),
            "工作归档".to_string(),
            "学习笔记".to_string(),
        ];
        store
            .session_folders
            .insert("sess-arch-1".to_string(), "工作归档".to_string());
        store
            .session_folders
            .insert("sess-stale".to_string(), "工作归档".to_string());
        store
            .session_folders
            .insert("sess-arch-2".to_string(), "隐式新建".to_string());
        write_archive_store_to_path(&archived_p, &store).unwrap();

        let reloaded_store = read_archive_store_from_path(&archived_p);
        assert_eq!(
            reloaded_store.folders,
            vec![
                "工作归档".to_string(),
                "学习笔记".to_string(),
                "隐式新建".to_string()
            ]
        );
        assert_eq!(
            reloaded_store
                .session_folders
                .get("sess-arch-1")
                .map(String::as_str),
            Some("工作归档")
        );
        assert_eq!(
            reloaded_store
                .session_folders
                .get("sess-arch-2")
                .map(String::as_str),
            Some("隐式新建")
        );
        assert!(!reloaded_store.session_folders.contains_key("sess-stale"));
        assert_eq!(
            read_archived_session_ids_from_path(&archived_p),
            archived_set
        );

        // Per-session model map persistence & raw slug resolution
        let sm_p = base.join("ratatui_session_models.json");
        assert!(read_session_models_from_path(&sm_p).is_empty());
        let mut sm_map = HashMap::new();
        sm_map.insert("sess-orch".to_string(), "Orchestrator (Neon)".to_string());
        sm_map.insert("sess-neon".to_string(), "Gemini 4 Neon (High)".to_string());
        write_session_models_to_path(&sm_p, &sm_map).unwrap();
        assert_eq!(read_session_models_from_path(&sm_p), sm_map);
        assert_eq!(
            resolve_model_slug_to_display("gemini-pro-orchestrator-neon").as_deref(),
            Some("Orchestrator (Neon)")
        );
        assert_eq!(
            resolve_model_slug_to_display("gemini-4-neon-high").as_deref(),
            Some("Gemini 4 Neon (High)")
        );
        assert_eq!(
            resolve_model_slug_to_display("gemini-flash-worker-agy"),
            None
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn btw_side_question_uses_skip_permissions_plan_mode_retries_transient_eof_and_ignores_stderr_warnings()
     {
        use std::os::unix::fs::PermissionsExt;

        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("ratatui_btw_test_{uniq}"));
        let _ = fs::remove_dir_all(&base);
        let btw_ws = base.join("btw_ws");
        let add_dir_ws = base.join("project_ws");
        fs::create_dir_all(&btw_ws).unwrap();
        fs::create_dir_all(&add_dir_ws).unwrap();

        let make_exec = |name: &str, body: &str| {
            let p = base.join(name);
            fs::write(&p, body).unwrap();
            let mut perms = fs::metadata(&p).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&p, perms).unwrap();
            p
        };

        // 1 & 2. Verify CLI flags (has --dangerously-skip-permissions + --mode plan, no --disable-slash-commands)
        //        and normal JSON `result` response succeeds.
        let argv_log = base.join("argv.json");
        let ok_script = format!(
            "#!/usr/bin/env python3\nimport json, sys\nwith open({argv_log:?}, 'w') as f:\n    json.dump(sys.argv[1:], f)\nprint(json.dumps({{'event':'init','conversation_id':'btw-temp-1'}}))\nprint(json.dumps({{'event':'result','conversation_id':'btw-temp-1','result':{{'status':'SUCCESS','response':'已只读确认。'}}}}))\n",
            argv_log = argv_log.to_string_lossy()
        );
        let ok_bin = make_exec("mock_btw_ok.py", &ok_script);
        let req = BtwRequest {
            workspace_dir: add_dir_ws.to_string_lossy().into_owned(),
            model_display: "Gemini 4 Neon (High)".into(),
            orchestrator_settings_json: None,
            prompt: "当前逻辑安全吗？".into(),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let slot: TurnChildSlot = Arc::new(Mutex::new(None));
        let out_ok = run_btw_side_question_with_options(
            req.clone(),
            &ok_bin,
            &btw_ws,
            &[10],
            false,
            cancel,
            slot,
        );
        assert_eq!(out_ok.response_text.as_deref(), Some("已只读确认。"));
        assert!(out_ok.error_message.is_none(), "{:?}", out_ok.error_message);

        let argv: Vec<String> =
            serde_json::from_str(&fs::read_to_string(&argv_log).unwrap()).unwrap();
        assert!(
            argv.contains(&"--dangerously-skip-permissions".to_string()),
            "argv={argv:?}"
        );
        assert!(
            argv.windows(2).any(|w| w == ["--mode", "plan"]),
            "expected --mode plan in argv={argv:?}"
        );
        assert!(
            argv.windows(2)
                .any(|w| w == ["--output-format", "stream-json"]),
            "expected --output-format stream-json in argv={argv:?}"
        );
        assert!(
            argv.windows(2)
                .any(|w| w == ["--add-dir", add_dir_ws.to_string_lossy().as_ref()]),
            "expected --add-dir in argv={argv:?}"
        );
        assert!(
            argv.windows(2)
                .any(|w| w == ["--model", "gemini-4-neon-high"]),
            "expected --model in argv={argv:?}"
        );
        assert!(
            argv.iter().any(|a| a == "-p=当前逻辑安全吗？"),
            "expected tight -p= prompt in argv={argv:?}"
        );
        assert!(
            !argv.contains(&"--disable-slash-commands".to_string()),
            "must NOT pass --disable-slash-commands in argv={argv:?}"
        );

        // 3. Transient EOF on attempt 1 automatically retries attempt 2 and succeeds.
        let count_file = base.join("retry_count.txt");
        let retry_script = format!(
            "#!/usr/bin/env python3\nimport json, pathlib, sys\np = pathlib.Path({count_file:?})\nn = int(p.read_text()) + 1 if p.exists() else 1\np.write_text(str(n))\nif n == 1:\n    sys.stderr.write('stream failed: EOF\\n')\n    sys.exit(1)\nprint(json.dumps({{'event':'result','conversation_id':'btw-temp-2','result':{{'status':'SUCCESS','response':'重试后回答成功'}}}}))\n",
            count_file = count_file.to_string_lossy()
        );
        let retry_bin = make_exec("mock_btw_retry.py", &retry_script);
        let out_retry = run_btw_side_question_with_options(
            req.clone(),
            &retry_bin,
            &btw_ws,
            &[10],
            false,
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(None)),
        );
        assert_eq!(out_retry.response_text.as_deref(), Some("重试后回答成功"));
        assert!(
            out_retry.error_message.is_none(),
            "{:?}",
            out_retry.error_message
        );
        assert_eq!(fs::read_to_string(&count_file).unwrap().trim(), "2");

        // 4. Non-JSON failure with only `warning:` on stderr falls back to exit-code error rather than warning noise.
        let warn_script = "#!/usr/bin/env python3\nimport sys\nsys.stderr.write('warning: --mode plan has no effect while slash command expansion is disabled.\\n')\nsys.exit(2)\n";
        let warn_bin = make_exec("mock_btw_warn_only.py", warn_script);
        let out_warn = run_btw_side_question_with_options(
            req,
            &warn_bin,
            &btw_ws,
            &[],
            false,
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(None)),
        );
        assert!(out_warn.response_text.is_none());
        let err_msg = out_warn
            .error_message
            .expect("expected fallback error message");
        assert!(
            err_msg.contains("`/btw` 未返回回答（退出码 Some(2)）"),
            "err={err_msg}"
        );
        assert!(!err_msg.contains("warning:"), "err={err_msg}");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn ask_question_hook_registration_and_unix_socket_bridge_work() {
        let base = std::env::temp_dir().join(format!(
            "rt_ask_{:x}_{:x}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| (d.as_nanos() & 0xffff_ffff) as u32)
                .unwrap_or(0)
        ));
        fs::create_dir_all(&base).unwrap();

        // 1. ensure_ask_question_hook_in_path preserves existing hook keys & is idempotent
        let hooks_p = base.join("hooks.json");
        fs::write(&hooks_p, "{\n  \"existing-user-hook\": {\"Stop\": []}\n}\n").unwrap();
        let fake_exe = base.join("ratatui-anticli");
        ensure_ask_question_hook_in_path(&hooks_p, &fake_exe).unwrap();
        ensure_ask_question_hook_in_path(&hooks_p, &fake_exe).unwrap();
        let hooks_val: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&hooks_p).unwrap()).unwrap();
        assert!(hooks_val.get("existing-user-hook").is_some());
        let cmd_val =
            hooks_val["ratatui-anticli-ask-question"]["PreToolUse"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap();
        assert_eq!(cmd_val, format!("{} --ask-hook-bridge", fake_exe.display()));

        // 2. Without RATATUI_ANTICLI_ASK_SOCK, bridge passes through with `allow` immediately
        let hook_stdin = serde_json::json!({
            "hookEventName": "PreToolUse",
            "conversationId": "conv-ask-1",
            "toolCall": {
                "id": "call_123",
                "name": "ask_question",
                "args": {
                    "questions": [
                        {"question": "Pick DB", "options": ["SQLite", "Postgres"], "is_multi_select": false}
                    ]
                }
            }
        })
        .to_string();
        assert_eq!(
            run_ask_hook_bridge_with_sock(&hook_stdin, None, Some("sess-ui-1")),
            "{\"decision\":\"allow\"}"
        );

        // 3. With active AskQuestionBridgeServer, bridge delivers question to UI receiver & formats user answer
        let (server, rx) = AskQuestionBridgeServer::start_in_dir(&base).unwrap();
        let sock_copy = server.sock_path().to_path_buf();
        let sock_verify = sock_copy.clone();
        let stdin_copy = hook_stdin.clone();
        let bridge_handle = thread::spawn(move || {
            run_ask_hook_bridge_with_sock(&stdin_copy, Some(&sock_copy), Some("sess-ui-1"))
        });

        let incoming = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(incoming.request.session_id, "sess-ui-1");
        assert_eq!(incoming.request.conversation_id, "conv-ask-1");
        assert_eq!(incoming.request.questions.len(), 1);
        assert_eq!(incoming.request.questions[0].question, "Pick DB");
        assert_eq!(
            incoming.request.questions[0].options,
            vec!["SQLite".to_string(), "Postgres".to_string()]
        );

        incoming
            .reply_tx
            .send(AskBridgeResponse {
                cancelled: false,
                answers: vec![AgentQuestionAnswer {
                    question: "Pick DB".to_string(),
                    selected: vec!["Postgres".to_string()],
                }],
            })
            .unwrap();

        let decision_raw = bridge_handle.join().unwrap();
        let decision_val: serde_json::Value = serde_json::from_str(&decision_raw).unwrap();
        assert_eq!(decision_val["decision"].as_str(), Some("deny"));
        let reason = decision_val["reason"].as_str().unwrap();
        assert!(reason.contains(RATATUI_ASK_ANSWER_PREFIX));
        assert!(reason.contains("Q1 (Pick DB): Postgres"));

        // 4. Transcript step recognizer marks answered ask_question steps as Done (not Failed)
        let (st, note) = summarize_tool_result_step(
            "ERROR",
            &format!("tool call denied by pre-tool hook: {reason}"),
        );
        assert_eq!(st, LiveStepState::Done);
        assert_eq!(note.as_deref(), Some("已提交选择"));

        drop(server);
        assert!(!sock_verify.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn reap_expired_persistent_agy_workers_evicts_stale_and_keeps_fresh() {
        use std::os::unix::fs::PermissionsExt;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| (d.as_nanos() & 0xffff_ffff) as u32)
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("rt_reap_pool_{:x}_{:x}", std::process::id(), nonce));
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();

        let mock_bin = base.join("mock_warm_agy.py");
        let script = "#!/usr/bin/env python3\nimport sys\nfor _ in sys.stdin:\n    pass\n";
        fs::write(&mock_bin, script).unwrap();
        let mut perms = fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_bin, perms).unwrap();

        let ws_str = ws.to_string_lossy().into_owned();
        let stale_id = format!("conv-reap-stale-{:x}-{:x}", std::process::id(), nonce);
        let fresh_id = format!("conv-reap-fresh-{:x}-{:x}", std::process::id(), nonce);

        // 1. Isolated pool verification with short TTL (works regardless of system uptime)
        let iso_pool: Mutex<HashMap<String, PersistentAgyWorker>> = Mutex::new(HashMap::new());
        let mut iso_stale = PersistentAgyWorker::spawn(
            &mock_bin,
            Some(&stale_id),
            Some(&stale_id),
            &ws_str,
            &[],
            None,
            ExecutionMode::Auto,
            None,
        )
        .expect("spawn iso stale");
        let iso_stale_child = Arc::clone(&iso_stale.child);
        iso_stale.last_used = Instant::now()
            .checked_sub(Duration::from_secs(2))
            .unwrap_or_else(Instant::now);

        let iso_fresh = PersistentAgyWorker::spawn(
            &mock_bin,
            Some(&fresh_id),
            Some(&fresh_id),
            &ws_str,
            &[],
            None,
            ExecutionMode::Auto,
            None,
        )
        .expect("spawn iso fresh");
        {
            let mut guard = iso_pool.lock().unwrap();
            guard.insert(stale_id.clone(), iso_stale);
            guard.insert(fresh_id.clone(), iso_fresh);
        }
        let alive_before = alive_worker_ids_in_pool(&iso_pool);
        assert!(alive_before.contains(&stale_id));
        assert!(alive_before.contains(&fresh_id));

        let iso_reaped = reap_expired_workers_in_pool(&iso_pool, Duration::from_millis(500));
        assert_eq!(iso_reaped, vec![stale_id.clone()]);
        assert!(
            iso_stale_child
                .lock()
                .unwrap()
                .try_wait()
                .unwrap()
                .is_some(),
            "reaped stale worker process must be terminated outside lock"
        );
        let alive_after = alive_worker_ids_in_pool(&iso_pool);
        assert!(!alive_after.contains(&stale_id));
        assert!(alive_after.contains(&fresh_id));
        if let Some(mut rem) = iso_pool.lock().unwrap().remove(&fresh_id) {
            let _ = rem.shutdown();
        }

        // 2. Global PERSISTENT_AGY_POOL public API verification with 600s TTL backdating
        if let Some(expired_ts) =
            Instant::now().checked_sub(PERSISTENT_WORKER_IDLE_TTL + Duration::from_secs(5))
        {
            let w_stale = PersistentAgyWorker::spawn(
                &mock_bin,
                Some(&stale_id),
                Some(&stale_id),
                &ws_str,
                &[],
                None,
                ExecutionMode::Auto,
                None,
            )
            .expect("spawn global stale");
            let global_stale_child = Arc::clone(&w_stale.child);
            let w_fresh = PersistentAgyWorker::spawn(
                &mock_bin,
                Some(&fresh_id),
                Some(&fresh_id),
                &ws_str,
                &[],
                None,
                ExecutionMode::Auto,
                None,
            )
            .expect("spawn global fresh");
            return_persistent_worker(stale_id.clone(), w_stale);
            return_persistent_worker(fresh_id.clone(), w_fresh);
            {
                let mut pool = persistent_agy_pool().lock().unwrap();
                if let Some(w) = pool.get_mut(&stale_id) {
                    w.last_used = expired_ts;
                }
            }
            let global_alive_before = alive_persistent_agy_worker_ids();
            assert!(global_alive_before.contains(&stale_id));
            assert!(global_alive_before.contains(&fresh_id));

            let reaped = reap_expired_persistent_agy_workers();
            assert!(reaped.contains(&stale_id));
            assert!(!reaped.contains(&fresh_id));
            assert!(
                global_stale_child
                    .lock()
                    .unwrap()
                    .try_wait()
                    .unwrap()
                    .is_some()
            );
            let global_alive_after = alive_persistent_agy_worker_ids();
            assert!(!global_alive_after.contains(&stale_id));
            assert!(global_alive_after.contains(&fresh_id));
            evict_persistent_agy_worker(&fresh_id);
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn hooks_json_corrupt_or_non_object_never_clobbers_and_bom_and_spaces_work() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_hooks_safety_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();

        let exe = base.join("my dir/it's ratatui-anticli");
        assert_eq!(
            shell_quote_posix_path(&exe),
            format!("'{}'", exe.to_string_lossy().replace('\'', "'\\''"))
        );
        assert_eq!(
            shell_quote_posix_path(Path::new("/usr/local/bin/ratatui-anticli")),
            "/usr/local/bin/ratatui-anticli"
        );

        // resolve_hook_target_exe rejects test binaries under target/*/deps and prefers prod install
        assert!(
            resolve_hook_target_exe(
                Path::new("/repo/target/debug/deps/ratatui_anticli-1234"),
                None
            )
            .is_none()
        );
        let prod_fake = base.join("prod_bin");
        atomic_write_bytes(&prod_fake, b"bin").unwrap();
        assert_eq!(
            resolve_hook_target_exe(
                Path::new("/repo/target/debug/ratatui-anticli"),
                Some(&prod_fake)
            ),
            Some(prod_fake.clone())
        );

        // 1. Corrupt JSON (comments / truncated) returns InvalidData and preserves bytes verbatim
        let corrupt_path = base.join("corrupt_hooks.json");
        let corrupt_bytes = b"{ /* comment */ \"custom\": [1, 2, ";
        atomic_write_bytes(&corrupt_path, corrupt_bytes).unwrap();
        let err = ensure_ask_question_hook_in_path(&corrupt_path, &exe).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&corrupt_path).unwrap(), corrupt_bytes);

        // 2. Non-object JSON root (`[]`) returns InvalidData and preserves bytes verbatim
        let arr_path = base.join("array_hooks.json");
        let arr_bytes = b"[{\"existing\": true}]\n";
        atomic_write_bytes(&arr_path, arr_bytes).unwrap();
        let err = ensure_ask_question_hook_in_path(&arr_path, &exe).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&arr_path).unwrap(), arr_bytes);

        // 3. Valid UTF-8 BOM JSON preserves existing user hook and inserts quoted bridge command
        let bom_path = base.join("bom_hooks.json");
        let bom_content =
            "\u{FEFF}{\"user-custom-hook\":{\"PreToolUse\":[{\"matcher\":\"bash\"}]}}\n";
        atomic_write_bytes(&bom_path, bom_content.as_bytes()).unwrap();
        ensure_ask_question_hook_in_path(&bom_path, &exe).unwrap();
        let parsed: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&bom_path).unwrap()).unwrap();
        assert!(parsed.get("user-custom-hook").is_some());
        let cmd_str =
            parsed["ratatui-anticli-ask-question"]["PreToolUse"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap();
        assert_eq!(
            cmd_str,
            format!("{} --ask-hook-bridge", shell_quote_posix_path(&exe))
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn atomic_write_bytes_concurrent_threads_leave_no_tmp_and_valid_json() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_atomic_conc_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let target = base.join("shared.json");

        let mut handles = Vec::new();
        for tid in 0..8usize {
            let p = target.clone();
            handles.push(thread::spawn(move || {
                for iter in 0..25usize {
                    let payload = serde_json::json!({
                        "thread": tid,
                        "iter": iter,
                        "data": "并发原子写验证"
                    });
                    save_json_atomic(&p, &payload).expect("concurrent save_json_atomic");
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let raw = fs::read_to_string(&target).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&raw).expect("valid final JSON");
        assert_eq!(parsed["data"], "并发原子写验证");

        let leftovers: Vec<_> = fs::read_dir(&base)
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| name.contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn run_command_output_with_timeout_kills_hung_process_group() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 5"]);
        let started = Instant::now();
        let err = run_command_output_with_timeout(&mut cmd, Duration::from_millis(120))
            .expect_err("hung process must time out");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "timeout took too long: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn transcript_incremental_tailer_handles_appends_partial_lines_reset_and_truncation() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_tailer_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let sid = "sess-tailer";
        let tpath = transcript_path_in_dir(&base, sid);
        fs::create_dir_all(tpath.parent().unwrap()).unwrap();

        let line1 = r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","content":"first"}"#;
        let line2 = r#"{"source":"MODEL","type":"PLANNER_RESPONSE","thinking":"思考中","content":"读取","tool_calls":[{"name":"read_file","args":{"Path":"/tmp/a.rs"}}]}"#;
        fs::write(&tpath, format!("{line1}\n{line2}\n")).unwrap();

        let act1 = extract_live_turn_activity_in_dir(&base, sid, "first", ExecutionMode::Auto, 1);
        assert_eq!(act1.tool_steps.len(), 1);
        assert_eq!(act1.tool_steps[0].state, LiveStepState::Running);

        // Append partial JSON line without newline -> must keep previous state intact
        let line3_full = r#"{"source":"MODEL","type":"GENERIC","status":"DONE","content":"ok"}"#;
        let split_at = 20;
        {
            let mut f = OpenOptions::new().append(true).open(&tpath).unwrap();
            f.write_all(&line3_full.as_bytes()[..split_at]).unwrap();
        }
        let act2 = extract_live_turn_activity_in_dir(&base, sid, "first", ExecutionMode::Auto, 2);
        assert_eq!(act2.tool_steps.len(), 1);
        assert_eq!(act2.tool_steps[0].state, LiveStepState::Running);

        // Complete the trailing line -> transitions to Done cleanly
        {
            let mut f = OpenOptions::new().append(true).open(&tpath).unwrap();
            f.write_all(&line3_full.as_bytes()[split_at..]).unwrap();
            f.write_all(b"\n").unwrap();
        }
        let act3 = extract_live_turn_activity_in_dir(&base, sid, "first", ExecutionMode::Auto, 3);
        assert_eq!(act3.tool_steps.len(), 1);
        assert_eq!(act3.tool_steps[0].state, LiveStepState::Done);

        // Append a new USER_INPUT turn -> resets previous turn tool steps
        let line4 = r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","content":"second"}"#;
        let line5 = r#"{"source":"MODEL","type":"PLANNER_RESPONSE","content":"","tool_calls":[{"name":"run_command","args":{"CommandLine":"cargo test"}}]}"#;
        {
            let mut f = OpenOptions::new().append(true).open(&tpath).unwrap();
            f.write_all(format!("{line4}\n{line5}\n").as_bytes())
                .unwrap();
        }
        let act4 = extract_live_turn_activity_in_dir(&base, sid, "second", ExecutionMode::Auto, 4);
        assert_eq!(act4.tool_steps.len(), 1);
        assert!(act4.tool_steps[0].detail.contains("cargo test"));

        // Truncate/rewrite file shorter -> cursor resets cleanly from offset 0
        fs::write(&tpath, format!("{line1}\n")).unwrap();
        let act5 = extract_live_turn_activity_in_dir(&base, sid, "first", ExecutionMode::Auto, 5);
        assert!(act5.tool_steps.is_empty());

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn host_ipc_client_unix_socket_roundtrip_delivers_actions_settings_and_window_state() {
        let sock_path = std::env::temp_dir().join(format!(
            "ratatui_host_ipc_test_{}_{}.sock",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_file(&sock_path);
        let listener = std::os::unix::net::UnixListener::bind(&sock_path).unwrap();
        let (state_tx, state_rx) = mpsc::channel::<bool>();

        let srv_handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let reader_stream = stream.try_clone().unwrap();
            let mut lines = BufReader::new(reader_stream).lines();
            let l1: serde_json::Value =
                serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            let l2: serde_json::Value =
                serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            let l3: serde_json::Value =
                serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            assert_eq!(l1["type"], "window_action");
            assert_eq!(l1["action"], "minimize");
            assert_eq!(l2["type"], "ui_settings");
            assert_eq!(l3["type"], "modal");
            assert_eq!(l3["active"], true);
            stream
                .write_all(b"{\"type\":\"window_state\",\"maximized\":true}\n")
                .unwrap();
            stream.flush().unwrap();
        });

        let client = HostIpcClient::connect_to_path(&sock_path, move |is_max| {
            let _ = state_tx.send(is_max);
        })
        .unwrap();
        assert!(client.send_window_action(1, "minimize"));
        assert!(client.send_ui_settings(&UiSettings::default()));
        assert!(client.send_modal_overlay_json(&serde_json::json!({"active": true, "col": 5})));

        srv_handle.join().unwrap();
        let got_max = state_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(got_max);

        let _ = fs::remove_file(&sock_path);
    }
}
