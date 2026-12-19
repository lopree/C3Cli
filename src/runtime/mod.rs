pub mod agy_pool;
pub mod ask_bridge;
pub mod host_ipc;
pub mod json_store;
pub mod port;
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
pub use port::*;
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
    use std::ops::Deref;
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    struct TempTestDir(PathBuf);

    impl Deref for TempTestDir {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl AsRef<Path> for TempTestDir {
        fn as_ref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempTestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn temp_test_dir(tag: &str) -> TempTestDir {
        static SEQ: AtomicUsize = AtomicUsize::new(1);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let p =
            std::env::temp_dir().join(format!("ratatui_{tag}_{}_{n}_{ts:x}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).expect("create temp test dir");
        TempTestDir(p)
    }

    fn write_exec_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, body).expect("write mock script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&p).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&p, perms).unwrap();
        }
        p
    }

    fn write_skill_md(root: &Path, dir_name: &str, skill_name: &str, desc: &str) {
        let dir = root.join(dir_name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {skill_name}\ndescription: {desc}\n---\n"),
        )
        .unwrap();
    }

    fn write_brain_transcript(base: &Path, sid: &str, body: &str) -> PathBuf {
        let p = transcript_path_in_dir(base, sid);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, body).unwrap();
        p
    }

    fn set_file_mtime(path: &Path, when: SystemTime) {
        OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-6,
            "actual={actual} != expected={expected}"
        );
    }

    fn rem_frac(bucket: &Option<QuotaBucket>) -> f64 {
        bucket.as_ref().unwrap().remaining_fraction.unwrap()
    }

    fn query_db_title(db_path: &Path, sid: &str) -> String {
        let conn = Connection::open(db_path).unwrap();
        conn.query_row(
            "SELECT title FROM conversation_summaries WHERE conversation_id = ?1",
            params![sid],
            |r| r.get(0),
        )
        .unwrap()
    }

    fn rt_sess(id: &str, title: &str, ws: &str, updated: &str) -> SessionItem {
        SessionItem {
            id: id.into(),
            title: title.into(),
            preview: String::new(),
            workspace: ws.into(),
            updated_at: updated.into(),
        }
    }

    fn agy_req(
        sid: &str,
        ws: &str,
        model: &str,
        exec_mode: ExecutionMode,
        prompt: &str,
    ) -> AgyTurnRequest {
        AgyTurnRequest {
            requested_session_id: sid.into(),
            ui_session_id: None,
            workspace_dir: ws.into(),
            model_display: model.into(),
            exec_mode,
            prompt: prompt.into(),
            custom_title: None,
            orchestrator_settings_json: None,
        }
    }

    fn spawn_test_worker(bin: &Path, id: &str, ws: &str) -> PersistentAgyWorker {
        PersistentAgyWorker::spawn(
            bin,
            Some(id),
            Some(id),
            ws,
            &[],
            None,
            ExecutionMode::Auto,
            None,
        )
        .expect("spawn test worker")
    }

    fn run_turn_test(
        req: AgyTurnRequest,
        bin: &Path,
        delays: &[u64],
        dir: Option<&Path>,
    ) -> AgyTurnOutcome {
        let cancel = Arc::new(AtomicBool::new(false));
        let slot: TurnChildSlot = Arc::new(Mutex::new(None));
        match dir {
            Some(d) => {
                run_agy_turn_cancellable_in_dir(req, bin, delays, false, Some(d), cancel, slot)
            }
            None => run_agy_turn_cancellable_with_options(req, bin, delays, false, cancel, slot),
        }
    }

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

        let raw_4 = "<USER_REQUEST>\n切换\n</USER_REQUEST>\n<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from Gemini 3.8 Flash (High) to Gemini Hydrogen (High). No need\n</USER_SETTINGS_CHANGE>";
        assert_eq!(
            extract_model_selection(raw_4).as_deref(),
            Some("Gemini Hydrogen (High)")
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
        let catalog = build_model_catalog("Gemini Carbon (High)", "Gemini Carbon (Medium)");
        let (fam_idx, tier_indices) = init_picker_selection(&catalog, "Gemini Carbon (High)");
        assert_eq!(catalog[fam_idx].family, "Gemini Carbon");
        assert!(catalog[fam_idx].has_multi_tiers);
        assert_eq!(
            catalog[fam_idx].compose_name(tier_indices[fam_idx]),
            "Gemini Carbon (High)"
        );

        let gpt_oss = catalog
            .iter()
            .find(|c| c.family == "GPT-OSS 120B")
            .expect("GPT-OSS 120B present");
        assert!(!gpt_oss.has_multi_tiers);
        assert_eq!(gpt_oss.compose_name(0), "GPT-OSS 120B (Medium)");
        assert_eq!(
            model_display_to_agy_slug("Gemini Hydrogen (XHigh)").as_deref(),
            Some("gemini-4-hydrogen-xhigh")
        );
        assert_eq!(
            model_display_to_agy_slug("GPT-OSS 120B (Medium)").as_deref(),
            Some("gpt-oss-120b-medium")
        );
    }

    #[test]
    fn helium_and_legacy_gemini_4_names_canonicalize() {
        assert_eq!(
            model_display_to_agy_slug("Gemini Helium (XHigh)").as_deref(),
            Some("gemini-helium-xhigh")
        );
        assert_eq!(
            model_display_to_agy_slug("Gemini 4 Neon (High)").as_deref(),
            Some("gemini-4-neon-high")
        );
        assert_eq!(
            resolve_model_slug_to_display("gemini-helium-high").as_deref(),
            Some("Gemini Helium (High)")
        );
        assert_eq!(
            resolve_model_slug_to_display("gemini-4-carbon-high").as_deref(),
            Some("Gemini Carbon (High)")
        );
        assert_eq!(
            normalize_model_stat_name("gemini-helium-high"),
            "Gemini Helium"
        );
        let cat = build_model_catalog("Gemini 4 Carbon (High)", "Gemini 4 Neon (High)");
        assert_eq!(
            cat.iter().filter(|c| c.family.contains("Carbon")).count(),
            1
        );
        assert!(
            cat.iter()
                .any(|c| c.family == "Gemini Helium" && c.tiers.len() == 4)
        );

        let base = temp_test_dir("rt_canon");
        let p = base.join("settings.json");
        fs::write(
            &p,
            r#"{"orchestrator":{"planner":"Gemini 4 Carbon (High)","executor":"Gemini 4 Hydrogen (Medium)"}}"#,
        )
        .unwrap();
        let cfg = ORCHESTRATOR_STORE.read_from_path(&p);
        assert_eq!(cfg.planner, "Gemini Carbon (High)");
        assert_eq!(cfg.executor, "Gemini Hydrogen (Medium)");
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
        let json = r#"{"quota":{"gemini-5h":{"remaining_fraction":0.942,"reset_in_seconds":7200},"gemini-weekly":{"remaining_fraction":0.983,"reset_in_seconds":86400},"3p-5h":{"remaining_fraction":1.0,"reset_in_seconds":3600},"3p-weekly":{"remaining_fraction":1.0,"reset_in_seconds":172800}}}"#;
        let q = parse_quota_from_json_str(json);

        // Orchestrator (Carbon) & (Argon) map to the underlying Gemini quota pool (94.2% / 98.3%), NOT untouched 100.0%
        assert!(uses_gemini_quota("Orchestrator (Carbon)"));
        assert!(uses_gemini_quota("Orchestrator (Argon)"));
        assert_eq!(q.format_5h("Orchestrator (Carbon)", false), "94.2%");
        assert_eq!(q.format_weekly("Orchestrator (Argon)", false), "98.3%");
        assert_eq!(q.format_5h("Orchestrator (Carbon)", true), "94.2%(2h)");
        assert_eq!(q.format_weekly("Orchestrator (Argon)", true), "98.3%(1d)");

        let json_with_reset_time = r#"{"quota":{"gemini-5h":{"remaining_fraction":0.99,"reset_time":"2099-01-01T00:00:00Z","reset_in_seconds":120},"gemini-weekly":{"remaining_fraction":0.85,"reset_time":"2099-01-02T00:00:00Z","reset_in_seconds":86400}}}"#;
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
        let base = temp_test_dir("rt");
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
    }

    #[test]
    fn window_dimensions_round_trip_and_clamping() {
        let base = temp_test_dir("rt");
        let path = base.join("window_size.json");

        assert!(WINDOW_SIZE_STORE.read_from_path(&path).is_none());

        let saved = WindowDimensions {
            columns: 196,
            lines: 52,
        };
        WINDOW_SIZE_STORE.write_to_path(&path, &saved).unwrap();
        assert_eq!(WINDOW_SIZE_STORE.read_from_path(&path), Some(saved));

        // Out-of-range values clamp cleanly on both write and read
        let extreme = WindowDimensions {
            columns: 20,
            lines: 999,
        };
        WINDOW_SIZE_STORE.write_to_path(&path, &extreme).unwrap();
        assert_eq!(
            WINDOW_SIZE_STORE.read_from_path(&path),
            Some(WindowDimensions {
                columns: MIN_WINDOW_COLUMNS,
                lines: MAX_WINDOW_LINES,
            })
        );
    }

    #[test]
    fn ui_settings_round_trip_and_theme_coordination() {
        let base = temp_test_dir("rt");
        let path = base.join("ui_settings.json");

        // Defaults match system monospace sentinel (ClaudeDark + "system" + 10pt + tips enabled)
        let def = UI_SETTINGS_STORE.read_from_path(&path);
        assert_eq!(def.theme_preset, crate::theme::ThemePreset::ClaudeDark);
        assert_eq!(def.font_family, "system");
        assert_eq!(def.font_size, 10);
        assert!(def.show_help_tips);

        // Blank / "system" / "monospace" normalize to "system"; explicit LXGW stays intact
        for raw_f in ["", "   ", "system", "SYSTEM", "monospace", "MonoSpace"] {
            assert_eq!(
                UiSettings {
                    font_family: raw_f.into(),
                    ..UiSettings::default()
                }
                .normalized()
                .font_family,
                "system"
            );
        }
        assert_eq!(
            UiSettings {
                font_family: "LXGW WenKai Mono".into(),
                ..UiSettings::default()
            }
            .normalized()
            .font_family,
            "LXGW WenKai Mono"
        );

        // Pure system monospace font parsers (KDE / GNOME / fc-list)
        assert_eq!(
            parse_kdeglobals_fixed_font(
                "[Other]\nfixed=Wrong,10\n[General]\nfixed=JetBrains Mono,10,-1,5,400,0,0,0,0,0\n"
            )
            .as_deref(),
            Some("JetBrains Mono")
        );
        assert_eq!(
            parse_gsettings_monospace_font("'Ubuntu Mono 11'\n").as_deref(),
            Some("Ubuntu Mono")
        );
        assert!(parse_fc_list_has_family(
            "DejaVu Sans Mono\nLXGW WenKai Mono,霞鹜文楷等宽\n",
            "LXGW WenKai Mono"
        ));
        assert!(!parse_fc_list_has_family(
            "DejaVu Sans Mono\nNoto Sans Mono\n",
            "LXGW WenKai Mono"
        ));

        let custom = UiSettings {
            theme_preset: crate::theme::ThemePreset::ClaudeParchment,
            font_family: "Hack".into(),
            font_size: 12,
            show_help_tips: false,
        };
        UI_SETTINGS_STORE
            .write_to_path(&path, &custom)
            .expect("write ui_settings");
        let loaded = UI_SETTINGS_STORE.read_from_path(&path);
        assert_eq!(loaded, custom);

        let raw = fs::read_to_string(&path).expect("read json");
        assert!(raw.contains("\"bg_hex\": \"#F3E7CC\""));
        assert!(raw.contains("\"fg_hex\": \"#242426\""));
        assert!(raw.contains("\"is_light\": true"));
    }

    #[test]
    fn lunar_calendar_and_daily_todo_expiration_work() {
        for ((y, m, d), expected) in [
            ((2024, 2, 10), (2024, 1, 1, false)),
            ((2025, 1, 29), (2025, 1, 1, false)),
            ((2025, 7, 25), (2025, 6, 1, true)),
            ((2026, 2, 17), (2026, 1, 1, false)),
            ((2026, 11, 14), (2026, 10, 6, false)),
        ] {
            assert_eq!(solar_to_lunar(y, m, d), Some(expected));
        }
        assert_eq!(
            format_gregorian_and_lunar(2026, 11, 14),
            "2026-11-14 周六 · 农历丙午年十月初六"
        );
        assert_eq!(
            format_gregorian_and_lunar(2025, 7, 25),
            "2025-07-25 周五 · 农历乙巳年闰六月初一"
        );

        let base = temp_test_dir("rt");
        let path = base.join("ratatui_todos.json");
        let mk_todo = |id, text: &str, done, date: &str| TodoItem {
            id,
            text: text.into(),
            done,
            created_date: date.into(),
        };
        let seed = vec![
            mk_todo(1, "昨日旧待办", false, "2026-11-13"),
            mk_todo(2, "今日保留待办", true, "2026-11-14"),
            mk_todo(3, "   ", false, "2026-11-14"),
        ];
        TODOS_STORE.write_to_path(&path, &seed).unwrap();

        let (loaded_today, changed) = read_todos_from_path(&path, "2026-11-14");
        assert!(changed && loaded_today.len() == 1);
        assert_eq!(loaded_today[0].text, "今日保留待办");
        assert!(loaded_today[0].done);

        let (loaded_next_day, next_changed) = read_todos_from_path(&path, "2026-11-15");
        assert!(next_changed && loaded_next_day.is_empty());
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

        let base = temp_test_dir("rt");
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
    }

    #[test]
    fn last_session_persistence_and_proc_cpu_mem_parsing_work() {
        let base = temp_test_dir("rt");
        let path = base.join("ratatui_last_session.json");

        assert_eq!(LAST_SESSION_STORE.read_from_path(&path), None);
        LAST_SESSION_STORE
            .write_to_path(&path, "  conv-alpha-123  ")
            .expect("write last session");
        assert_eq!(
            LAST_SESSION_STORE.read_from_path(&path).as_deref(),
            Some("conv-alpha-123")
        );

        let sample_sessions = vec![
            rt_sess("s-1", "会话1", "/ws/a", ""),
            rt_sess("s-2", "会话2", "/ws/a", ""),
            rt_sess("s-3", "会话3", "/ws/b", ""),
        ];
        assert_eq!(
            resolve_initial_session_index(&sample_sessions, Some("s-2"), |_| false),
            1
        );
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

        let s1 =
            parse_proc_stat_cpu("cpu  100 20 80 800 0 0 0 0 50 0\ncpu0 50 10 40 400 0 0 0 0\n")
                .unwrap();
        let s2 = parse_proc_stat_cpu("cpu  125 20 105 950 0 0 0 0 60 0\n").unwrap();
        assert_eq!(
            (s1, s2),
            (
                CpuTickSample {
                    total: 1000,
                    idle: 800
                },
                CpuTickSample {
                    total: 1200,
                    idle: 950
                }
            )
        );
        assert!((compute_cpu_usage_pct(s1, s2).unwrap() - 25.0).abs() < 0.01);
        assert_eq!(compute_cpu_usage_pct(s2, s2), None);

        let snap1 = parse_proc_meminfo(
            "MemTotal: 33554432 kB\nMemFree: 2097152 kB\nMemAvailable: 20971520 kB\n",
        )
        .unwrap();
        assert!(
            (snap1.total_gib - 32.0).abs() < 0.01
                && (snap1.used_gib - 12.0).abs() < 0.01
                && (snap1.percent - 37.5).abs() < 0.01
        );

        let snap2 = parse_proc_meminfo(
            "MemTotal: 16777216 kB\nMemFree: 4194304 kB\nBuffers: 1048576 kB\nCached: 3145728 kB\n",
        )
        .unwrap();
        assert!(
            (snap2.total_gib - 16.0).abs() < 0.01
                && (snap2.used_gib - 8.0).abs() < 0.01
                && (snap2.percent - 50.0).abs() < 0.01
        );
    }

    #[test]
    fn private_mode_config_roundtrip_and_asterisk_mask_work() {
        let base = temp_test_dir("rt");
        let cfg_path = base.join("ratatui_private_mode.json");

        assert_eq!(mask_title_asterisks("机密项目Beta"), "********");
        assert_eq!(mask_title_asterisks("第一行\n二"), "*****");
        assert_eq!(mask_title_asterisks(""), "*");

        let mut sess = HashSet::new();
        sess.insert("sess-b".to_string());
        sess.insert("sess-a".to_string());
        let mut wss = HashSet::new();
        wss.insert("/tmp/secret_ws".to_string());

        PRIVATE_MODE_STORE
            .write_to_path(&cfg_path, &(sess.clone(), wss.clone()))
            .expect("write private mode");
        let (loaded_sess, loaded_wss) = PRIVATE_MODE_STORE.read_from_path(&cfg_path);
        assert_eq!(loaded_sess, sess);
        assert_eq!(loaded_wss, wss);

        let missing = base.join("nonexistent.json");
        assert_eq!(
            PRIVATE_MODE_STORE.read_from_path(&missing),
            (HashSet::new(), HashSet::new())
        );
    }

    #[test]
    fn uploaded_file_token_formatting_and_extra_add_dir_extraction_work() {
        let base = temp_test_dir("rt");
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
    }

    #[test]
    fn stream_json_codec_and_persistent_worker_reuse_and_eof_retry_work() {
        let encoded = encode_stream_json_user_prompt("你好\nworld");
        assert!(encoded.ends_with('\n'));
        let encoded_val: serde_json::Value =
            serde_json::from_str(encoded.trim()).expect("valid stream-json input");
        assert_eq!(encoded_val["event"], "user");
        assert_eq!(encoded_val["message"]["role"], "user");
        assert_eq!(encoded_val["message"]["content"], "你好\nworld");

        for (raw, expected) in [
            (
                r#"{"event":"init","conversation_id":"cid-1","init":{"cwd":"/tmp"}}"#,
                StreamJsonEvent::Init {
                    conversation_id: Some("cid-1".into()),
                },
            ),
            (
                r#"{"event":"step_update","conversation_id":"cid-1","step_update":{"text_delta":"片"}}"#,
                StreamJsonEvent::StepDelta {
                    conversation_id: Some("cid-1".into()),
                    text_delta: Some("片".into()),
                },
            ),
            (
                r#"{"event":"error","error":"temporary drop"}"#,
                StreamJsonEvent::ErrorNotice {
                    message: "temporary drop".into(),
                },
            ),
            (
                r#"{"event":"result","result":{"conversation_id":"cid-1","status":"OK","response":"done","finished_reason":"stop"}}"#,
                StreamJsonEvent::Result {
                    conversation_id: Some("cid-1".into()),
                    status_ok: true,
                    response: Some("done".into()),
                    error: None,
                    finished_reason: Some("stop".into()),
                },
            ),
            (
                r#"{"event":"result","result":{"conversation_id":"cid-1","status":"ERROR","response":"","error":"Post \"https://example\": EOF","finished_reason":"error"}}"#,
                StreamJsonEvent::Result {
                    conversation_id: Some("cid-1".into()),
                    status_ok: false,
                    response: None,
                    error: Some("Post \"https://example\": EOF".into()),
                    finished_reason: Some("error".into()),
                },
            ),
        ] {
            assert_eq!(parse_stream_json_line(raw), Some(expected));
        }
        for s in [
            "API error (attempt 1): Post \"https://daily-cloudcode-pa.googleapis.com\": EOF",
            "request failed: stream idle timeout (5m0s): context deadline exceeded",
            "UNAVAILABLE (code 503): busy",
        ] {
            assert!(is_transient_agy_network_error(s));
        }
        for s in ["quota exceeded 429", "You are not logged into Antigravity."] {
            assert!(!is_transient_agy_network_error(s));
        }

        let base = temp_test_dir("rt");
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let marker = base.join("eof_once.marker");
        let args_log = base.join("argv.txt");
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
        print(json.dumps({{ "event": "result", "result": {{ "conversation_id": "conv-persist-1", "status": "ERROR", "response": "", "error": "request failed: Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse\": EOF", "finished_reason": "error" }} }}), flush=True)
        sys.exit(1)
    print(json.dumps({{ "event": "result", "result": {{ "conversation_id": "conv-persist-1", "status": "OK", "response": f"reply:{{prompt}}:pid={{os.getpid()}}", "finished_reason": "stop" }} }}), flush=True)
"#,
            args_log = args_log.to_string_lossy().into_owned(),
            marker = marker.to_string_lossy().into_owned(),
        );
        let mock_bin = write_exec_script(&base, "mock_agy.py", &script);

        evict_persistent_agy_worker("conv-persist-1");
        let ws_str = ws.to_string_lossy().into_owned();

        let model = "Gemini Hydrogen (High)";
        let run_p = |prompt: &str| {
            run_turn_test(
                agy_req(
                    "conv-persist-1",
                    &ws_str,
                    model,
                    ExecutionMode::Plan,
                    prompt,
                ),
                &mock_bin,
                &[20, 20, 20, 20],
                None,
            )
        };
        let out1 = run_p("hello-1");
        assert!(out1.error_message.is_none(), "{:?}", out1.error_message);
        let pid1 = out1
            .response_text
            .unwrap()
            .strip_prefix("reply:hello-1:pid=")
            .unwrap()
            .to_string();

        assert!(has_alive_persistent_agy_worker("conv-persist-1"));
        assert!(!is_session_locked_by_other_process("conv-persist-1"));

        let out2 = run_p("hello-2");
        assert!(out2.error_message.is_none(), "{:?}", out2.error_message);
        assert_eq!(
            out2.response_text.as_deref(),
            Some(format!("reply:hello-2:pid={pid1}").as_str())
        );

        let out3 = run_p("trigger-eof-once");
        assert!(out3.error_message.is_none(), "{:?}", out3.error_message);
        assert!(
            out3.response_text
                .unwrap()
                .starts_with("reply:trigger-eof-once:pid=")
        );

        let recorded_argv = fs::read_to_string(&args_log).unwrap();
        assert!(recorded_argv.contains("--dangerously-skip-permissions"));
        assert!(recorded_argv.contains("--mode plan"));
        assert!(recorded_argv.contains("--input-format stream-json"));
        assert!(recorded_argv.contains("--output-format stream-json"));

        evict_persistent_agy_worker("conv-persist-1");
    }

    fn create_test_summaries_db(db_path: &Path) -> Connection {
        let conn = Connection::open(db_path).expect("open test sqlite");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS conversation_summaries (conversation_id TEXT PRIMARY KEY, title TEXT, preview TEXT, step_count INTEGER, last_modified_time TEXT, workspace_uris TEXT, status TEXT, source TEXT, project_id TEXT, agent_name TEXT, parent_conversation_id TEXT, nesting_depth INTEGER);",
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
            "INSERT INTO conversation_summaries (conversation_id, title, preview, step_count, last_modified_time, workspace_uris, status, source, project_id, agent_name, parent_conversation_id, nesting_depth) VALUES (?1, ?2, 'preview', 5, '2026-11-15T06:00:00Z', ?3, 'DONE', ?4, '', '', '', 0)",
            params![id, title, format!(r#"["{workspace_uri}"]"#), source],
        )
        .expect("insert summary row");
    }

    #[test]
    fn pbtxt_title_parser_handles_utf8_escapes_and_octal() {
        for (raw, expected) in [
            ("title:\"电脑助手\"\n".as_bytes(), Some("电脑助手")),
            (
                b"title:\"CAD Drawing Conversion Automation\"",
                Some("CAD Drawing Conversion Automation"),
            ),
            (
                b"  title : \"hello \\\"world\\\" \\\\ path\" \r\n",
                Some("hello \"world\" \\ path"),
            ),
            (br#"title:"\347\224\265\350\204\221""#, Some("电脑")),
            (
                b"# header\ntitle_other:\"ignore\"\ntitle: \"final\"\n",
                Some("final"),
            ),
            (b"title: \"   \"\n", None),
        ] {
            assert_eq!(parse_pbtxt_title(raw).as_deref(), expected);
        }
    }

    #[test]
    fn renamed_session_survives_agy_sqlite_and_pbtxt_overwrite() {
        let base = temp_test_dir("rt");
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
        assert_eq!(query_db_title(&db_path, sid), "自定义永久标题");
        assert_eq!(
            fs::read(base.join("annotations").join(format!("{sid}.pbtxt"))).unwrap(),
            "title:\"自定义永久标题\"\n".as_bytes()
        );

        delete_session_in_dir(&base, sid).unwrap();
        assert!(!load_custom_session_titles_in_dir(&base).contains_key(sid));
    }

    #[test]
    fn legacy_pbtxt_user_rename_backfills_and_heals_reverted_db() {
        let base = temp_test_dir("rt");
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

        let custom_titles = load_custom_session_titles_in_dir(&base);
        assert_eq!(
            custom_titles.get(renamed_sid).map(String::as_str),
            Some("X长文处理")
        );
        assert!(!custom_titles.contains_key(auto_sid));
        assert_eq!(query_db_title(&db_path, renamed_sid), "X长文处理");
    }

    #[test]
    fn placeholder_promotion_migrates_mid_turn_custom_title() {
        let base = temp_test_dir("rt");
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
    }

    #[test]
    fn completed_reply_in_transcript_prevents_false_transient_retry() {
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

        let base = temp_test_dir("rt");
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();

        let tag = base.file_name().unwrap().to_string_lossy().into_owned();
        let conv_done = format!("conv-done-no-retry-{tag}");
        let conv_incomplete = format!("conv-incomplete-retry-{tag}");

        let prior_lines = concat!(
            r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"old q"}"#,
            "\n",
            r#"{"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"old answer"}"#,
            "\n"
        );
        let logs_done = write_brain_transcript(&base, &conv_done, prior_lines)
            .parent()
            .unwrap()
            .to_path_buf();
        let logs_incomplete = write_brain_transcript(&base, &conv_incomplete, prior_lines)
            .parent()
            .unwrap()
            .to_path_buf();

        let invoke_done_log = base.join("invocations_done.txt");
        let invoke_incomplete_log = base.join("invocations_incomplete.txt");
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
    print(json.dumps({{ "event": "result", "result": {{ "conversation_id": {conv_done:?}, "status": "ERROR", "response": "", "error": "stream terminated: unexpected EOF (response may be truncated)", "finished_reason": "error" }} }}), flush=True)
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
        print(json.dumps({{ "event": "result", "result": {{ "conversation_id": {conv_incomplete:?}, "status": "ERROR", "response": "", "error": "request failed: Post \"https://example\": EOF", "finished_reason": "error" }} }}), flush=True)
        sys.exit(1)
    with open(tpath, "a", encoding="utf-8") as tf:
        tf.write(json.dumps({{"source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE", "content": "重试后完成", "tool_calls": []}}) + "\n")
    print(json.dumps({{ "event": "result", "result": {{ "conversation_id": {conv_incomplete:?}, "status": "OK", "response": "重试后完成", "finished_reason": "stop" }} }}), flush=True)
"#,
            logs_done = logs_done.to_string_lossy().into_owned(),
            logs_incomplete = logs_incomplete.to_string_lossy().into_owned(),
            inv_done = invoke_done_log.to_string_lossy().into_owned(),
            inv_incomplete = invoke_incomplete_log.to_string_lossy().into_owned(),
            conv_done = conv_done,
            conv_incomplete = conv_incomplete,
        );
        let mock_bin = write_exec_script(&base, "mock_agy_transcript.py", &script);

        evict_persistent_agy_worker(&conv_done);
        evict_persistent_agy_worker(&conv_incomplete);
        let ws_str = ws.to_string_lossy().into_owned();

        // Case A: completed tool-free PLANNER_RESPONSE DONE already on disk -> must NOT retry!
        let out_done = run_turn_test(
            agy_req(
                &conv_done,
                &ws_str,
                "Gemini Hydrogen (High)",
                ExecutionMode::Plan,
                "done-then-eof",
            ),
            &mock_bin,
            &[20, 20],
            Some(&base),
        );
        assert!(
            out_done.error_message.is_none(),
            "unexpected error: {:?}",
            out_done.error_message
        );
        assert!(!out_done.cancelled);
        assert_eq!(out_done.response_text.as_deref(), Some("已经完整回答完毕"));
        assert_eq!(
            fs::read_to_string(&invoke_done_log)
                .unwrap()
                .lines()
                .count(),
            1
        );

        // Case B: only tool-call step on disk before EOF -> MUST still retry and recover on attempt 2!
        let out_incomplete = run_turn_test(
            agy_req(
                &conv_incomplete,
                &ws_str,
                "Gemini Hydrogen (High)",
                ExecutionMode::Plan,
                "incomplete-then-eof",
            ),
            &mock_bin,
            &[20, 20],
            Some(&base),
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
    }

    #[test]
    fn headless_usage_json_parsing_and_newest_wins_quota_cache_work() {
        let usage_payload = r#"{"conversation_id":"","status":"SUCCESS","num_turns":0,"command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.768,"reset_time":"2026-11-21T01:11:45Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":0.736,"reset_time":"2026-11-15T02:22:50Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":1.0,"reset_time":"2026-11-21T23:36:18Z"},{"id":"3p-5h","window":"5h","remaining_fraction":0.92,"reset_time":"2026-11-15T04:36:18Z"}]}]}}}"#;
        let parsed = parse_quota_from_json_str(usage_payload);
        assert!(parsed.has_any_bucket());
        assert_close(rem_frac(&parsed.gemini_5h), 0.736);
        assert_close(rem_frac(&parsed.gemini_weekly), 0.768);
        assert_close(rem_frac(&parsed.third_party_5h), 0.92);
        assert_close(rem_frac(&parsed.third_party_weekly), 1.0);
        assert_eq!(
            parsed.gemini_5h.as_ref().unwrap().reset_epoch_secs,
            parse_iso8601_to_epoch("2026-11-15T02:22:50Z")
        );

        let base = temp_test_dir("rt");
        let statusline_path = base.join("statusline.json");
        let cache_path = base.join("ratatui_quota_cache.json");

        fs::write(
            &statusline_path,
            r#"{"quota":{"gemini-5h":{"remaining_fraction":0.90},"gemini-weekly":{"remaining_fraction":0.95},"3p-5h":{"remaining_fraction":1.0},"3p-weekly":{"remaining_fraction":1.0}}}"#,
        )
        .unwrap();
        set_file_mtime(
            &statusline_path,
            SystemTime::now() - Duration::from_secs(10),
        );

        let script = r#"#!/usr/bin/env python3
import json, sys
assert sys.argv[1:5] == ["-p", "/usage", "--output-format", "json"], sys.argv
print(json.dumps({ "conversation_id": "", "status": "SUCCESS", "command": { "name": "usage", "data": { "groups": [ { "name": "Gemini Models", "buckets": [ {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.72, "reset_time": "2026-11-15T02:22:50Z"}, {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.76, "reset_time": "2026-11-21T01:11:45Z"} ] }, { "name": "Claude and GPT models", "buckets": [ {"id": "3p-5h", "window": "5h", "remaining_fraction": 1.0}, {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1.0} ] } ] } } }), flush=True)
"#;
        let mock_agy = write_exec_script(&base, "mock_agy_usage.py", script);

        let refreshed =
            refresh_quota_via_agy_with_paths(&mock_agy, &cache_path, Duration::from_secs(5))
                .expect("headless /usage refresh must succeed");
        assert_close(rem_frac(&refreshed.gemini_5h), 0.72);

        let snap1 = load_statusline_snapshot_from_paths(&statusline_path, Some(&cache_path));
        assert_close(rem_frac(&snap1.quota.gemini_5h), 0.72);
        let stamp_after_cache =
            check_statusline_stamp_from_paths(&statusline_path, Some(&cache_path));

        fs::write(
            &statusline_path,
            r#"{"quota":{"gemini-5h":{"remaining_fraction":0.65},"gemini-weekly":{"remaining_fraction":0.74},"3p-5h":{"remaining_fraction":1.0},"3p-weekly":{"remaining_fraction":1.0}}}"#,
        )
        .unwrap();
        set_file_mtime(
            &statusline_path,
            SystemTime::now() + Duration::from_secs(10),
        );

        let stamp_after_tmp =
            check_statusline_stamp_from_paths(&statusline_path, Some(&cache_path));
        assert_ne!(stamp_after_cache, stamp_after_tmp);

        let snap2 = load_statusline_snapshot_from_paths(&statusline_path, Some(&cache_path));
        assert_close(rem_frac(&snap2.quota.gemini_5h), 0.65);
        let (_, _, synced_cache) = read_quota_file(&cache_path).unwrap();
        assert_close(rem_frac(&synced_cache.gemini_5h), 0.65);
    }

    #[test]
    fn quota_refresh_streams_early_on_hung_shutdown_and_retries_transient_eof() {
        let base = temp_test_dir("rt_quota");

        // 1) Fast `agy usage --json` emits valid JSON immediately, then hangs 10s simulating
        // `Language server shutdown timed out`. Must succeed quickly without timing out.
        let hang_cache = base.join("hang_cache.json");
        let hang_script = r#"#!/usr/bin/env python3
import json, sys, time
assert sys.argv[1:3] == ["usage", "--json"], sys.argv
print(json.dumps({
    "conversation_id": "",
    "status": "SUCCESS",
    "command": {"name": "usage", "data": {"groups": [
        {"name": "Gemini Models", "buckets": [
            {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.93, "reset_time": "2099-01-01T00:00:00Z"},
            {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.91, "reset_time": "2099-01-05T00:00:00Z"}
        ]},
        {"name": "Claude and GPT models", "buckets": [
            {"id": "3p-5h", "window": "5h", "remaining_fraction": 1.0},
            {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1.0}
        ]}
    ]}}
}), flush=True)
time.sleep(10)
"#;
        let mock_hang = write_exec_script(&base, "mock_agy_hang.py", hang_script);
        let t0 = Instant::now();
        let q1 = refresh_quota_via_agy_with_paths(&mock_hang, &hang_cache, Duration::from_secs(2))
            .expect("streaming early-exit must succeed despite hung shutdown");
        assert!(
            t0.elapsed() < Duration::from_millis(1500),
            "should return immediately after JSON line, took {:?}",
            t0.elapsed()
        );
        assert_close(rem_frac(&q1.gemini_5h), 0.93);
        assert_close(rem_frac(&q1.gemini_weekly), 0.91);

        // 2) Transient proxy EOF on attempt 1 -> automatically retries and succeeds on attempt 2.
        let retry_cache = base.join("retry_cache.json");
        let counter_file = base.join("retry_count.txt");
        let retry_script = format!(
            r#"#!/usr/bin/env python3
import json, pathlib, sys
assert sys.argv[1:3] == ["usage", "--json"], sys.argv
p = pathlib.Path({counter:?})
n = int(p.read_text()) + 1 if p.exists() else 1
p.write_text(str(n))
if n == 1:
    print('Error: Eligibility check failed: Post "https://daily-cloudcode-pa.googleapis.com/v1internal:loadCodeAssist": EOF', file=sys.stderr, flush=True)
    sys.exit(1)
print(json.dumps({{"quota": {{"gemini-5h": {{"remaining_fraction": 0.88}}, "gemini-weekly": {{"remaining_fraction": 0.94}}}}}}), flush=True)
"#,
            counter = counter_file.to_string_lossy()
        );
        let mock_retry = write_exec_script(&base, "mock_agy_retry.py", &retry_script);
        let q2 =
            refresh_quota_via_agy_with_paths(&mock_retry, &retry_cache, Duration::from_secs(3))
                .expect("transient EOF must retry and succeed");
        assert_close(rem_frac(&q2.gemini_5h), 0.88);
        assert_eq!(fs::read_to_string(&counter_file).unwrap().trim(), "2");

        // 3) Permanent auth error must not retry or fall back.
        let auth_cache = base.join("auth_cache.json");
        let auth_counter = base.join("auth_count.txt");
        let auth_script = format!(
            r#"#!/usr/bin/env python3
import pathlib, sys
p = pathlib.Path({counter:?})
n = int(p.read_text()) + 1 if p.exists() else 1
p.write_text(str(n))
print("You are not logged into Antigravity.", file=sys.stderr, flush=True)
sys.exit(1)
"#,
            counter = auth_counter.to_string_lossy()
        );
        let mock_auth = write_exec_script(&base, "mock_agy_auth.py", &auth_script);
        let err = refresh_quota_via_agy_with_paths(&mock_auth, &auth_cache, Duration::from_secs(3))
            .expect_err("auth error must fail without retrying");
        assert!(err.contains("not logged into"), "unexpected err: {err}");
        assert_eq!(fs::read_to_string(&auth_counter).unwrap().trim(), "1");
    }

    #[test]
    fn non_git_workspace_and_transcript_files_populate_right_panel_cleanly() {
        let base = temp_test_dir("rt");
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

        set_file_mtime(&hardware, SystemTime::now() - Duration::from_secs(60));

        // Percent-encode `技术规格书.docx` just like real Markdown file:// links do
        let agreement_uri = format!(
            "file://{}/{}/%E6%8A%80%E6%9C%AF%E8%A7%84%E6%A0%BC%E4%B9%A6.docx#L1-L5",
            ws.display(),
            "核心模块文档"
        );
        let double_quoted_path = serde_json::to_string(settlement_pdf.to_str().unwrap()).unwrap();
        let line1 = serde_json::json!({
            "source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE", "content": "",
            "tool_calls": [
                {"name": "write_file", "args": {"Path": double_quoted_path}},
                {"name": "write_file", "args": {"Path": stray_tmp_file.to_str().unwrap()}}
            ]
        });
        let line2 = serde_json::json!({
            "source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE",
            "content": format!("已生成 [技术规格书.docx]({agreement_uri})，参考 [hosts](file:///etc/hosts)。"),
            "tool_calls": []
        });
        write_brain_transcript(&cli_dir, sid, &format!("{line1}\n{line2}\n"));

        let entries = collect_right_panel_files_with_cli_dir(
            Some(&cli_dir),
            ws.to_str().unwrap(),
            sid,
            "项目文档整理示例会话",
        );
        let labels: Vec<&str> = entries.iter().map(|e| e.label.as_str()).collect();

        for expected in [
            "核心模块文档/技术规格书.docx",
            "导出文档/架构总览.pdf",
            "核心模块文档/系统架构与模块配置明细表.docx",
        ] {
            assert!(labels.contains(&expected), "labels={labels:?}");
        }
        let pos_agreement = labels
            .iter()
            .position(|&l| l == "核心模块文档/技术规格书.docx")
            .unwrap();
        let pos_pdf = labels
            .iter()
            .position(|&l| l == "导出文档/架构总览.pdf")
            .unwrap();
        assert!(pos_agreement < pos_pdf, "labels={labels:?}");
        for forbidden in [
            "GEMINI.md",
            ".~lock",
            "foo.pyc",
            "other.md",
            "hosts",
            "stray_scratch",
        ] {
            assert!(!labels.iter().any(|l| l.contains(forbidden)));
        }

        // No duplicates
        let unique: HashSet<&str> = labels.iter().copied().collect();
        assert_eq!(unique.len(), labels.len(), "duplicate labels: {labels:?}");
    }

    #[test]
    fn token_usage_summary_aggregates_all_time_today_7d_and_per_session_cleanly() {
        let base = temp_test_dir("rt");
        write_brain_transcript(
            &base,
            "sess-1",
            &[
                r#"{"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-17T03:00:00Z","input_tokens":10000,"cache_read_tokens":90000,"output_tokens":2000}"#,
                r#"{"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-01T03:00:00Z","input_tokens":5000,"cache_read_tokens":40000,"output_tokens":1000}"#,
            ]
            .join("\n"),
        );
        write_brain_transcript(
            &base,
            "sess-2-unlisted",
            r#"{"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-15T04:00:00Z","input_tokens":20000,"cache_read_tokens":180000,"output_tokens":5000}"#,
        );

        let listed = vec![rt_sess(
            "sess-1",
            "会话一",
            "/tmp/ws",
            "2026-11-17 11:00:00",
        )];
        let summary = collect_token_usage_summary_in_dir(
            &base,
            &listed,
            Some("sess-1"),
            "2026-11-17",
            "2026-11-11",
        );

        assert_eq!(summary.session_count, 2);
        assert_eq!(
            (
                summary.all_time.input_tokens,
                summary.all_time.cache_read_tokens,
                summary.all_time.output_tokens,
                summary.all_time.step_count,
                summary.all_time.total(),
                summary.all_time.cache_hit_pct(),
            ),
            (35_000, 310_000, 8_000, 3, 353_000, 90)
        );
        assert_close(summary.all_time.estimated_cost_usd(), 0.181);

        for (model, expected_nd) in [
            ("gemini-4-neon-high", 18_150_000_000),
            ("gemini-3.8-flash-high", 4_575_000_000),
            ("Claude Opus 5.5 (High)", 24_200_000_000),
        ] {
            assert_eq!(
                estimate_step_cost_nanodollars(model, 1_000_000, 1_000_000, 1_000_000),
                expected_nd
            );
        }

        write_brain_transcript(
            &base,
            "sess-3-model",
            &[
                r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","content":"<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to Claude Opus 5.5 (High).\n</USER_SETTINGS_CHANGE>"}"#,
                r#"{"source":"MODEL","type":"PLANNER_RESPONSE","created_at":"2026-11-17T03:10:00Z","input_tokens":1000000,"cache_read_tokens":0,"output_tokens":0}"#,
                r#"{"source":"MODEL","type":"PLANNER_RESPONSE","created_at":"2026-11-17T03:11:00Z","model":"gemini-3.8-flash-high","input_tokens":1000000,"cache_read_tokens":0,"output_tokens":0}"#,
            ]
            .join("\n"),
        );
        let s3_summary = collect_token_usage_summary_in_dir(
            &base,
            &[],
            Some("sess-3-model"),
            "2026-11-17",
            "2026-11-11",
        );
        assert_close(s3_summary.current_session.estimated_cost_usd(), 4.75);
        assert_close(s3_summary.all_time.estimated_cost_usd(), 4.931);
        assert_eq!(s3_summary.current_session_by_model.len(), 2);
        assert_eq!(s3_summary.today_by_model[0].model, "Claude Opus 5.5");
        assert_eq!(s3_summary.today_per_session.len(), 2);
        assert_eq!(
            s3_summary.daily_totals.get("2026-11-17").copied(),
            Some(2_102_000)
        );

        for (n, s) in [
            (945, "945"),
            (1_500, "1.5千"),
            (102_000, "10.2万"),
            (12_340_000, "1234万"),
            (550_200_000, "5.50亿"),
        ] {
            assert_eq!(format_token_cn(n), s);
        }
        assert_eq!(
            normalize_model_stat_name("gemini-4-hydrogen-tiered-high"),
            "Gemini Hydrogen"
        );
        assert_eq!(
            normalize_model_stat_name("gemini-pro-orchestrator"),
            "Orchestrator"
        );
        let hm = recent_heatmap_weeks("2026-11-26", 4);
        assert_eq!((hm.len(), hm[0].len()), (7, 4));
        assert_eq!(hm[3][3].as_deref(), Some("2026-11-26"));
        assert!(hm[4][3].is_none());

        let mut dt_map = BTreeMap::new();
        dt_map.insert("2026-09-18".to_string(), 50_000);
        dt_map.insert("2026-11-26".to_string(), 120_000);
        assert_eq!(
            available_heatmap_months(&dt_map, "2026-11-26"),
            vec![(2026, 9), (2026, 10), (2026, 11)]
        );
        assert_eq!(
            available_heatmap_months(&BTreeMap::new(), "2026-11-26"),
            vec![(2026, 11)]
        );

        let nov_grid = month_calendar_grid(2026, 11, "2026-11-26");
        assert_eq!(nov_grid.len(), 6);
        assert_eq!(nov_grid[0][6].as_deref(), Some("2026-11-01"));
        assert_eq!(nov_grid[4][3].as_deref(), Some("2026-11-26"));
        assert!(nov_grid[0][0].is_none() && nov_grid[4][4].is_none() && nov_grid[5][0].is_none());

        let oct_grid = month_calendar_grid(2026, 10, "2026-11-26");
        assert_eq!(
            oct_grid.iter().flatten().filter(|c| c.is_some()).count(),
            31
        );

        for (v, s) in [
            (0.0, "$0.00"),
            (0.0038, "$0.0038"),
            (206.42, "$206.42"),
            (1_250.0, "$1.25k"),
        ] {
            assert_eq!(format_api_cost_usd(v), s);
        }
        for (v, s) in [(0.0, "¥0.00"), (12.34, "¥12.34"), (1378.72, "¥1379")] {
            assert_eq!(format_api_cost_cny(v), s);
        }
        assert_eq!(
            (
                summary.today.total(),
                summary.last_7d.total(),
                summary.current_session.total()
            ),
            (102_000, 307_000, 148_000)
        );
        assert_eq!(summary.per_session[0].session_id, "sess-2-unlisted");
        assert_eq!(summary.per_session[1].session_id, "sess-1");

        for (n, s) in [
            (950, "950"),
            (8_500, "8.5k"),
            (128_400, "128k"),
            (12_340_000, "12.3M"),
            (1_250_000_000, "1.25B"),
        ] {
            assert_eq!(format_token_compact(n), s);
        }
    }

    #[test]
    fn skill_frontmatter_discovery_and_agy_command_fallback_work() {
        let base = temp_test_dir("rt");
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
        write_skill_md(
            &global_skills,
            "ffmpeg-skill",
            "ffmpeg-skill",
            "Global lower-priority description",
        );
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
    }

    #[test]
    fn discover_categorized_skills_from_roots_groups_builtin_third_party_and_workspace() {
        let base = temp_test_dir("rt");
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

        write_skill_md(
            &builtin_dir,
            "run-workflow",
            "run-workflow",
            "Built-in multi-agent workflow orchestrator.",
        );
        write_skill_md(
            &third_party_dir,
            "story-studio",
            "story-studio",
            "历史与真实人物故事的中文内容制作。",
        );
        write_skill_md(
            &third_party_dir,
            "modern-web-guidance",
            "modern-web-guidance",
            "Modern web guidance.",
        );
        write_skill_md(
            &third_party_dir,
            "gflow-cli",
            "gflow-cli",
            "Install with uv tool install gflow-cli (https://github.com/ffroliva/gflow-cli).",
        );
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
        write_skill_md(
            &ws_dir,
            "repo-helper",
            "repo-helper",
            "Project-specific test skill.",
        );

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
        OUTLINE_LABELS_STORE
            .write_to_path(&labels_path, &labels)
            .unwrap();
        let reloaded = OUTLINE_LABELS_STORE.read_from_path(&labels_path);
        assert_eq!(
            reloaded
                .get("sess-1")
                .and_then(|m| m.get(&0))
                .map(String::as_str),
            Some("自定义大纲一")
        );
    }

    #[test]
    fn compact_checkpoint_prevents_retry_spam_and_renders_clean_transcript() {
        for s in ["/compact", "/compact 保留主题细节", "  /COMPACT\n继续"] {
            assert!(is_compact_slash_prompt(s));
        }
        for s in ["/compact-foo", "帮我说明/compact", "你好世界你好世界"] {
            assert!(!is_compact_slash_prompt(s));
        }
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
        assert!(matches!(
            ev_compact,
            StreamJsonEvent::Result { status_ok: true, response: Some(ref r), .. }
            if r == COMPACT_CHECKPOINT_DONE_REPLY
        ));

        let base = temp_test_dir("rt");
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();

        let (conv_ckpt, conv_early_eof, conv_auto_ckpt) = (
            "conv-compact-ckpt",
            "conv-compact-early-eof",
            "conv-normal-autockpt",
        );
        let prior = concat!(
            r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-11-17T09:00:00Z","content":"<USER_REQUEST>\nold ask\n</USER_REQUEST>"}"#,
            "\n",
            r#"{"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-17T09:01:00Z","input_tokens":10000,"cache_read_tokens":200000,"output_tokens":500,"content":"old answer"}"#,
            "\n"
        );
        for cid in [conv_ckpt, conv_early_eof, conv_auto_ckpt] {
            write_brain_transcript(&base, cid, prior);
        }

        let inv_a = base.join("inv_a.txt");
        let inv_b = base.join("inv_b.txt");
        let inv_c = base.join("inv_c.txt");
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
        tf.write(json.dumps({ "source": "USER_EXPLICIT", "type": "USER_INPUT", "status": "DONE", "created_at": "2026-11-17T09:08:34Z", "content": "<USER_REQUEST>\n/compact\n</USER_REQUEST>" }) + "\n")
        tf.write(json.dumps({ "source": "SYSTEM", "type": "CHECKPOINT", "status": "DONE", "created_at": "2026-11-17T09:08:34Z", "input_tokens": 268258, "cache_read_tokens": 0, "output_tokens": 4076, "content": "# Resuming from a compaction\nsummary" }) + "\n")
    print(json.dumps({ "event": "result", "result": { "conversation_id": "__CONV_CKPT__", "status": "ERROR", "response": "", "error": 'API error (attempt 2): request failed: Post "https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse": Post "https://oauth2.googleapis.com/token": EOF', "finished_reason": "error" } }), flush=True)
    sys.exit(1)

elif prompt.startswith("/compact "):
    record_attempt("__INV_B__")
    print(json.dumps({ "event": "result", "result": { "conversation_id": "__CONV_EARLY__", "status": "ERROR", "response": "", "error": 'Post "https://oauth2.googleapis.com/token": EOF', "finished_reason": "error" } }), flush=True)
    sys.exit(1)

else:
    idx = record_attempt("__INV_C__")
    tp = tpath("__CONV_AUTO__")
    if idx == 0:
        with open(tp, "a", encoding="utf-8") as tf:
            tf.write(json.dumps({ "source": "USER_EXPLICIT", "type": "USER_INPUT", "status": "DONE", "created_at": "2026-11-17T09:10:00Z", "content": "<USER_REQUEST>\n" + prompt + "\n</USER_REQUEST>" }) + "\n")
            tf.write(json.dumps({ "source": "SYSTEM", "type": "CHECKPOINT", "status": "DONE", "created_at": "2026-11-17T09:10:01Z", "input_tokens": 120000, "cache_read_tokens": 0, "output_tokens": 3500, "content": "# Resuming from automatic compaction" }) + "\n")
        print(json.dumps({ "event": "result", "result": { "conversation_id": "__CONV_AUTO__", "status": "ERROR", "response": "", "error": 'Post "https://oauth2.googleapis.com/token": EOF', "finished_reason": "error" } }), flush=True)
        sys.exit(1)
    with open(tp, "a", encoding="utf-8") as tf:
        tf.write(json.dumps({ "source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE", "created_at": "2026-11-17T09:10:05Z", "input_tokens": 18000, "cache_read_tokens": 0, "output_tokens": 420, "content": "排查结论已完成", "tool_calls": [] }) + "\n")
    print(json.dumps({ "event": "result", "result": { "conversation_id": "__CONV_AUTO__", "status": "OK", "response": "排查结论已完成", "finished_reason": "stop" } }), flush=True)
"##;
        let script = template
            .replace("__BASE_DIR__", &base.to_string_lossy())
            .replace("__INV_A__", &inv_a.to_string_lossy())
            .replace("__INV_B__", &inv_b.to_string_lossy())
            .replace("__INV_C__", &inv_c.to_string_lossy())
            .replace("__CONV_CKPT__", conv_ckpt)
            .replace("__CONV_EARLY__", conv_early_eof)
            .replace("__CONV_AUTO__", conv_auto_ckpt);
        let mock_bin = write_exec_script(&base, "mock_agy_compact.py", &script);

        for cid in [conv_ckpt, conv_early_eof, conv_auto_ckpt] {
            evict_persistent_agy_worker(cid);
        }
        let ws_str = ws.to_string_lossy().into_owned();

        let run_c = |cid: &str, prompt: &str| {
            run_turn_test(
                agy_req(
                    cid,
                    &ws_str,
                    "Gemini Hydrogen (High)",
                    ExecutionMode::Plan,
                    prompt,
                ),
                &mock_bin,
                &[10, 10],
                Some(&base),
            )
        };
        let out_a = run_c(conv_ckpt, "/compact");
        assert!(
            out_a.error_message.is_none(),
            "err_a: {:?}",
            out_a.error_message
        );
        assert_eq!(
            out_a.response_text.as_deref(),
            Some(COMPACT_CHECKPOINT_DONE_REPLY)
        );
        assert_eq!(fs::read_to_string(&inv_a).unwrap().lines().count(), 1);

        let out_b = run_c(conv_early_eof, "/compact 保留主题细节");
        assert_eq!(fs::read_to_string(&inv_b).unwrap().lines().count(), 1);
        assert!(out_b.error_message.unwrap().contains("执行 1 次"));

        let out_c = run_c(conv_auto_ckpt, "帮我排查问题");
        assert!(
            out_c.error_message.is_none(),
            "err_c: {:?}",
            out_c.error_message
        );
        assert_eq!(out_c.response_text.as_deref(), Some("排查结论已完成"));
        assert_eq!(fs::read_to_string(&inv_c).unwrap().lines().count(), 2);

        // Scenario D: load_session_transcript_in_dir resolves `/compact` + CHECKPOINT DONE cleanly
        let sess = rt_sess(conv_ckpt, "Compact Test", &ws_str, "2026-11-17 17:08");
        let tr = load_session_transcript_in_dir(Some(&base), &sess, "Gemini Hydrogen (High)");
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
    }

    #[test]
    fn fx_rates_parsing_caching_formatting_and_subagent_token_rollup_work() {
        let er_json = r#"{"result":"success","base_code":"CNY","rates":{"USD":0.149718,"JPY":23.896499,"AUD":0.222178,"TRY":7.518797,"ARS":232.012795}}"#;
        let snap1 = parse_cny_fx_json(er_json, 1_794_873_751).expect("parse er-api JSON");
        for (rate, cny100, f100) in [
            (snap1.usd, "14.97", "¥667.9"),
            (snap1.jpy, "2,390", "¥4.18"),
            (snap1.aud, "22.22", "¥450.1"),
            (snap1.try_rate, "751.9", "¥13.30"),
            (snap1.ars, "23,201", "¥0.431"),
            (0.0, "--", "--"),
        ] {
            assert_eq!(format_cny_100_amount(rate), cny100);
            assert_eq!(format_foreign_100_to_cny(rate), f100);
        }

        // 2. Parse jsdelivr fawazahmed0 currency-api fallback JSON
        let jsdelivr_json = r#"{"date":"2026-11-17","cny":{"usd":0.15,"jpy":24.0,"aud":0.22,"try":7.5,"ars":231.5}}"#;
        let snap2 = parse_cny_fx_json(jsdelivr_json, 1_794_900_000).expect("parse jsdelivr JSON");
        assert_eq!(format_cny_100_amount(snap2.usd), "15.00");
        assert_eq!(format_cny_100_amount(snap2.jpy), "2,400");
        assert!(parse_cny_fx_json(r#"{"rates":{"USD":0.0}}"#, 10).is_none());

        // 3. Cache roundtrip + subagent token rollup into parent session
        let base = temp_test_dir("rt");
        let cache_file = base.join("ratatui_fx_cache.json");
        FX_CACHE_STORE.write_to_path(&cache_file, &snap1).unwrap();
        let loaded = FX_CACHE_STORE
            .read_from_path(&cache_file)
            .expect("load fx cache");
        assert_eq!(loaded, snap1);

        let db_path = base.join("conversation_summaries.db");
        {
            let conn = create_test_summaries_db(&db_path);
            insert_test_summary_row(&conn, "parent-main", "主会话", "file:///tmp/ws", "");
            conn.execute(
                "INSERT INTO conversation_summaries (conversation_id, title, preview, step_count, last_modified_time, workspace_uris, status, source, project_id, agent_name, parent_conversation_id, nesting_depth) VALUES ('subagent-img', '', '', 6, '2026-11-17T10:00:00Z', '[\"file:///tmp/ws\"]', 'DONE', '', '', 'image-generator', 'parent-main', 1)",
                [],
            )
            .unwrap();
        }

        write_brain_transcript(
            &base,
            "parent-main",
            r#"{"created_at":"2026-11-16T08:00:00Z","input_tokens":10000,"cache_read_tokens":80000,"output_tokens":2000}"#,
        );
        write_brain_transcript(
            &base,
            "subagent-img",
            r#"{"created_at":"2026-11-17T08:00:00Z","input_tokens":5000,"cache_read_tokens":30000,"output_tokens":1000}"#,
        );

        let sessions = vec![rt_sess(
            "parent-main",
            "主会话",
            "/tmp/ws",
            "2026-11-17 10:00:00",
        )];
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
    }

    #[test]
    fn live_turn_activity_extracts_cli_checklist_tool_steps_results_and_subagents() {
        let base = temp_test_dir("rt");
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
                "INSERT INTO conversation_summaries (conversation_id, title, preview, step_count, last_modified_time, workspace_uris, status, source, project_id, agent_name, parent_conversation_id, nesting_depth) VALUES ('sub-research', '', '', 7, '2026-11-17T18:30:00Z', '[\"file:///tmp/ws\"]', 'DONE', '', '', 'research', ?1, 1)",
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
        for (idx, lbl, detail, state, note) in [
            (
                0,
                "Read",
                Some("src/ui.rs (L2610-L2735)"),
                LiveStepState::Done,
                None,
            ),
            (
                1,
                "Edit",
                Some("src/app.rs"),
                LiveStepState::Done,
                Some("已替换"),
            ),
            (
                2,
                "Bash",
                Some("Run unit tests"),
                LiveStepState::Done,
                Some("exit 0"),
            ),
            (3, "Bash", None, LiveStepState::Failed, Some("exit 101")),
            (4, "Bash", None, LiveStepState::Running, Some("后台运行中")),
        ] {
            let step = &act.tool_steps[idx];
            assert_eq!(step.tool_label, lbl);
            if let Some(d) = detail {
                assert_eq!(step.detail, d);
            }
            assert_eq!(step.state, state);
            if note.is_some() {
                assert_eq!(step.result_note.as_deref(), note);
            }
        }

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
    }

    #[test]
    fn parse_agy_models_output_handles_spinner_json_and_dynamic_slugs() {
        let raw = "\r⠋ Fetching available models...\r⠙ Fetching available models...\r{\"conversation_id\":\"\",\"status\":\"SUCCESS\",\"response\":\"gemini-4-neon-high\\tGemini Neon (High)\\n\",\"command\":{\"name\":\"models\",\"data\":{\"models\":[{\"id\":\"gemini-4-neon-high\",\"label\":\"Gemini Neon (High)\"},{\"id\":\"gemini-4-neon-xhigh\",\"label\":\"Gemini Neon (XHigh)\"},{\"id\":\"gemini-4-neon-medium\",\"label\":\"Gemini Neon (Medium)\"},{\"id\":\"gemini-4-neon-low\",\"label\":\"Gemini Neon (Low)\"},{\"id\":\"gemini-pro-orchestrator-neon\",\"label\":\"Orchestrator (Neon)\"},{\"id\":\"gemini-pro-orchestrator\",\"label\":\"Orchestrator (Carbon)\"},{\"id\":\"gemini-5-ultra-max\",\"label\":\"Gemini 5 Ultra (Max)\"}]}}}\n";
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
        assert!(uses_gemini_quota("Gemini Neon (High)"));

        let catalog = build_model_catalog_with_discovered(
            &discovered,
            "Gemini Neon (High)",
            "Gemini Neon (High)",
        );
        let neon = catalog
            .iter()
            .find(|c| c.family == "Gemini Neon")
            .expect("Gemini Neon family");
        assert_eq!(neon.tiers, vec!["Low", "Medium", "High", "XHigh"]);
        assert_eq!(
            neon.compose_name(neon.default_tier_idx),
            "Gemini Neon (High)"
        );

        let ultra = catalog
            .iter()
            .find(|c| c.family == "Gemini 5 Ultra")
            .expect("future model family auto-discovered");
        assert!(!ultra.has_multi_tiers);
        assert_eq!(ultra.compose_name(0), "Gemini 5 Ultra (Max)");
    }

    #[test]
    fn model_discovery_supports_none_tier_space_columns_streaming_and_retry() {
        // Space-padded plain text output + `None` effort tier sorting before `Low`.
        let spaced = "gemini-4-neon-high             Gemini Neon (High)\n\
                      gemini-4-neon-none             Gemini Neon (None)\n\
                      gemini-4-neon-low              Gemini Neon (Low)\n\
                      claude-opus-5-5-high           Claude Opus 5.5 (High)\n";
        let discovered = parse_agy_models_output(spaced);
        assert_eq!(discovered.len(), 4);
        let catalog = build_model_catalog_with_discovered(
            &discovered,
            "Gemini Neon (High)",
            "Gemini Neon (High)",
        );
        let neon = catalog
            .iter()
            .find(|c| c.family == "Gemini Neon")
            .expect("Gemini Neon present");
        assert_eq!(neon.tiers, vec!["None", "Low", "High"]);
        assert_eq!(
            resolve_model_query_with_discovered("gemini-4-neon-none", &catalog, &discovered)
                .as_deref(),
            Some("Gemini Neon (None)")
        );
        assert_eq!(
            resolve_model_query_with_discovered("opus", &catalog, &discovered).as_deref(),
            Some("Claude Opus 5.5 (High)")
        );
        assert_eq!(
            OrchestratorConfig::default().executor,
            "Gemini Hydrogen (High)"
        );
        // Orchestrator replaces retired Argon with Opus 5.5 even when `agy models` still returns Argon.
        let orch_raw = "gemini-pro-orchestrator-neon\tOrchestrator (Neon)\n\
                        gemini-pro-orchestrator\tOrchestrator (Carbon)\n\
                        gemini-pro-orchestrator-argon\tOrchestrator (Argon)\n";
        let orch_cat = build_model_catalog_with_discovered(
            &parse_agy_models_output(orch_raw),
            "Gemini Neon (High)",
            "Gemini Neon (High)",
        );
        let orch = orch_cat
            .iter()
            .find(|c| c.family == "Orchestrator")
            .expect("Orchestrator present");
        assert_eq!(orch.tiers, vec!["Neon", "Carbon", "Opus 5.5"]);
        assert_eq!(
            orchestrator_variant_to_planner_family("Opus 5.5"),
            "Claude Opus 5.5"
        );
        assert_eq!(
            planner_family_to_orchestrator_variant("Claude Opus 5.5"),
            Some("Opus 5.5")
        );
        assert_eq!(
            model_display_to_agy_slug("Orchestrator (Opus 5.5)").as_deref(),
            Some("gemini-pro-orchestrator")
        );
        assert!(!uses_gemini_quota("Orchestrator (Opus 5.5)"));

        // Streaming early-exit on hung shutdown + transient EOF retry.
        let base = temp_test_dir("rt_models");
        let counter_file = base.join("models_attempts.txt");
        let script = format!(
            r#"#!/usr/bin/env python3
import json, pathlib, sys, time
assert sys.argv[1:4] == ["--output-format", "json", "models"], sys.argv
p = pathlib.Path({counter:?})
n = int(p.read_text()) + 1 if p.exists() else 1
p.write_text(str(n))
if n == 1:
    print('Error: Post "https://daily-cloudcode-pa.googleapis.com/v1internal:fetchAvailableModels": EOF', file=sys.stderr, flush=True)
    sys.exit(1)
print(json.dumps({{"command": {{"name": "models", "data": {{"models": [
    {{"id": "gemini-4-neon-high", "label": "Gemini Neon (High)"}},
    {{"id": "gemini-4-neon-none", "label": "Gemini Neon (None)"}}
]}}}}}}), flush=True)
time.sleep(10)
"#,
            counter = counter_file.to_string_lossy()
        );
        let mock_agy = write_exec_script(&base, "mock_agy_models_retry.py", &script);
        let t0 = Instant::now();
        let models = fetch_agy_models_with_bin(&mock_agy).expect("must retry EOF and return early");
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "should exit early before 10s shutdown hang, took {:?}",
            t0.elapsed()
        );
        assert_eq!(models.len(), 2);
        assert_eq!(fs::read_to_string(&counter_file).unwrap().trim(), "2");
    }

    #[test]
    fn mock_agy_version_and_update_pipeline_refreshes_version_and_models() {
        let base = temp_test_dir("rt");
        let ver_file = base.join("version.txt");
        fs::write(&ver_file, "1.5.12\n").unwrap();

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
                    {"id": "gemini-4-neon-high", "label": "Gemini Neon (High)"},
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
        let mock_bin = write_exec_script(&base, "agy", script);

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
    }

    #[test]
    fn recovers_zero_step_transcript_session_and_persists_created_sessions() {
        let base = temp_test_dir("rt");
        let db_path = base.join("conversation_summaries.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (conversation_id text, title text NOT NULL DEFAULT '', preview text NOT NULL DEFAULT '', step_count integer NOT NULL DEFAULT 0, last_modified_time datetime NOT NULL, workspace_uris text NOT NULL, status text NOT NULL DEFAULT '', source text NOT NULL DEFAULT '', project_id text NOT NULL DEFAULT '', agent_name text NOT NULL DEFAULT '', parent_conversation_id text NOT NULL DEFAULT '', nesting_depth integer NOT NULL DEFAULT 0, battle_id text NOT NULL DEFAULT '', winning_conversation_id text NOT NULL DEFAULT '', not_fully_idle numeric NOT NULL DEFAULT false, killed numeric NOT NULL DEFAULT false, last_user_input_time datetime NOT NULL, last_user_input_step_index integer NOT NULL DEFAULT -1, app_data_dir text NOT NULL DEFAULT '', group_id text NOT NULL DEFAULT '', PRIMARY KEY (conversation_id));",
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

        write_brain_transcript(
            &base,
            sid_vanished,
            "{\"type\":\"USER_INPUT\",\"created_at\":\"2026-11-20T10:34:58Z\"}\n{\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"2026-11-20T10:46:51Z\"}\n",
        );
        let custom = BTreeMap::from([(sid_vanished.to_string(), "示例".to_string())]);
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
            [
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
            [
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
        assert_eq!(xdg_args, ["/usr/local/bin/agy", "--conversation", "cid-9"]);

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

        let base = temp_test_dir("rt");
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
        let initial_orch = ORCHESTRATOR_STORE.read_from_path(&settings_path);
        assert_eq!(initial_orch.planner, "Gemini Neon (High)");
        let custom_orch = OrchestratorConfig {
            planner: "Gemini Neon (XHigh)".into(),
            executor: "Gemini 3.8 Flash (Medium)".into(),
        };
        ORCHESTRATOR_STORE
            .write_to_path(&settings_path, &custom_orch)
            .unwrap();
        let loaded_orch = ORCHESTRATOR_STORE.read_from_path(&settings_path);
        assert_eq!(loaded_orch, custom_orch);
        let raw_saved = fs::read_to_string(&settings_path).unwrap();
        assert!(raw_saved.contains("\"uiTheme\": \"light\""));
        assert!(raw_saved.contains("\"planner\": \"Gemini Neon (XHigh)\""));
        assert!(raw_saved.contains("\"executor\": \"Gemini 3.8 Flash (Medium)\""));
        let override_json = custom_orch.to_settings_override_json();
        assert!(override_json.contains("\"orchestrator\""));
        assert!(override_json.contains("\"Gemini Neon (XHigh)\""));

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

        // Collapsed workspaces & archived session IDs persistence round-trip
        let collapsed_p = base.join("ratatui_collapsed_workspaces.json");
        assert!(
            COLLAPSED_WORKSPACES_STORE
                .read_from_path(&collapsed_p)
                .is_empty()
        );
        let collapsed_set = HashSet::from([
            "/mnt/mydata/Antigravity".to_string(),
            "/workspace/示例项目".to_string(),
        ]);
        COLLAPSED_WORKSPACES_STORE
            .write_to_path(&collapsed_p, &collapsed_set)
            .unwrap();
        assert_eq!(
            COLLAPSED_WORKSPACES_STORE.read_from_path(&collapsed_p),
            collapsed_set
        );

        let archived_p = base.join("ratatui_archived_sessions.json");
        assert!(
            ARCHIVE_STORE_FILE
                .read_from_path(&archived_p)
                .archived_ids
                .is_empty()
        );
        let archived_set = HashSet::from(["sess-arch-1".to_string(), "sess-arch-2".to_string()]);
        COLLAPSED_WORKSPACES_STORE
            .write_to_path(&archived_p, &archived_set)
            .unwrap();
        let mut store = ARCHIVE_STORE_FILE.read_from_path(&archived_p);
        assert_eq!(
            store.archived_ids.iter().cloned().collect::<HashSet<_>>(),
            archived_set
        );
        assert!(store.folders.is_empty() && store.session_folders.is_empty());

        store.folders = vec![
            "  工作归档  ".into(),
            "".into(),
            "工作归档".into(),
            "学习笔记".into(),
        ];
        store.session_folders = BTreeMap::from([
            ("sess-arch-1".into(), "工作归档".into()),
            ("sess-stale".into(), "工作归档".into()),
            ("sess-arch-2".into(), "隐式新建".into()),
        ]);
        ARCHIVE_STORE_FILE
            .write_to_path(&archived_p, &store)
            .unwrap();

        let reloaded_store = ARCHIVE_STORE_FILE.read_from_path(&archived_p);
        assert_eq!(reloaded_store.folders, ["工作归档", "学习笔记", "隐式新建"]);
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
            reloaded_store
                .archived_ids
                .into_iter()
                .collect::<HashSet<_>>(),
            archived_set
        );

        let sm_p = base.join("ratatui_session_models.json");
        assert!(SESSION_MODELS_STORE.read_from_path(&sm_p).is_empty());
        let sm_map = HashMap::from([
            ("sess-orch".to_string(), "Orchestrator (Neon)".to_string()),
            ("sess-neon".to_string(), "Gemini Neon (High)".to_string()),
        ]);
        SESSION_MODELS_STORE.write_to_path(&sm_p, &sm_map).unwrap();
        assert_eq!(SESSION_MODELS_STORE.read_from_path(&sm_p), sm_map);
        for (slug, disp) in [
            ("gemini-pro-orchestrator-neon", Some("Orchestrator (Neon)")),
            ("gemini-4-neon-high", Some("Gemini Neon (High)")),
            ("gemini-flash-worker-agy", None),
        ] {
            assert_eq!(resolve_model_slug_to_display(slug).as_deref(), disp);
        }
    }

    #[test]
    fn btw_side_question_uses_skip_permissions_plan_mode_retries_transient_eof_and_ignores_stderr_warnings()
     {
        let base = temp_test_dir("rt");
        let btw_ws = base.join("btw_ws");
        let add_dir_ws = base.join("project_ws");
        fs::create_dir_all(&btw_ws).unwrap();
        fs::create_dir_all(&add_dir_ws).unwrap();

        // 1 & 2. Verify CLI flags (has --dangerously-skip-permissions + --mode plan, no --disable-slash-commands)
        //        and normal JSON `result` response succeeds.
        let argv_log = base.join("argv.json");
        let ok_script = format!(
            "#!/usr/bin/env python3\nimport json, sys\nwith open({argv_log:?}, 'w') as f:\n    json.dump(sys.argv[1:], f)\nprint(json.dumps({{'event':'init','conversation_id':'btw-temp-1'}}))\nprint(json.dumps({{'event':'result','conversation_id':'btw-temp-1','result':{{'status':'SUCCESS','response':'已只读确认。'}}}}))\n",
            argv_log = argv_log.to_string_lossy()
        );
        let ok_bin = write_exec_script(&base, "mock_btw_ok.py", &ok_script);
        let req = BtwRequest {
            workspace_dir: add_dir_ws.to_string_lossy().into_owned(),
            model_display: "Gemini Neon (High)".into(),
            orchestrator_settings_json: None,
            prompt: "当前逻辑安全吗？".into(),
        };
        let run_btw = |bin: &Path, delays: &[u64]| {
            run_btw_side_question_with_options(
                req.clone(),
                bin,
                &btw_ws,
                delays,
                false,
                Arc::new(AtomicBool::new(false)),
                Arc::new(Mutex::new(None)),
            )
        };
        let out_ok = run_btw(&ok_bin, &[10]);
        assert_eq!(out_ok.response_text.as_deref(), Some("已只读确认。"));
        assert!(out_ok.error_message.is_none(), "{:?}", out_ok.error_message);

        let argv: Vec<String> =
            serde_json::from_str(&fs::read_to_string(&argv_log).unwrap()).unwrap();
        assert!(argv.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(!argv.contains(&"--disable-slash-commands".to_string()));
        assert!(argv.iter().any(|a| a == "-p=当前逻辑安全吗？"));
        let add_dir_s = add_dir_ws.to_string_lossy();
        for pair in [
            ["--mode", "plan"],
            ["--output-format", "stream-json"],
            ["--add-dir", add_dir_s.as_ref()],
            ["--model", "gemini-4-neon-high"],
        ] {
            assert!(
                argv.windows(2).any(|w| w == pair),
                "missing {pair:?} in {argv:?}"
            );
        }

        let count_file = base.join("retry_count.txt");
        let retry_script = format!(
            "#!/usr/bin/env python3\nimport json, pathlib, sys\np = pathlib.Path({count_file:?})\nn = int(p.read_text()) + 1 if p.exists() else 1\np.write_text(str(n))\nif n == 1:\n    sys.stderr.write('stream failed: EOF\\n')\n    sys.exit(1)\nprint(json.dumps({{'event':'result','conversation_id':'btw-temp-2','result':{{'status':'SUCCESS','response':'重试后回答成功'}}}}))\n",
            count_file = count_file.to_string_lossy()
        );
        let retry_bin = write_exec_script(&base, "mock_btw_retry.py", &retry_script);
        let out_retry = run_btw(&retry_bin, &[10]);
        assert_eq!(out_retry.response_text.as_deref(), Some("重试后回答成功"));
        assert!(out_retry.error_message.is_none());
        assert_eq!(fs::read_to_string(&count_file).unwrap().trim(), "2");

        let warn_script = "#!/usr/bin/env python3\nimport sys\nsys.stderr.write('warning: --mode plan has no effect while slash command expansion is disabled.\\n')\nsys.exit(2)\n";
        let warn_bin = write_exec_script(&base, "mock_btw_warn_only.py", warn_script);
        let out_warn = run_btw(&warn_bin, &[]);
        assert!(out_warn.response_text.is_none());
        let err_msg = out_warn.error_message.expect("fallback error message");
        assert!(
            err_msg.contains("`/btw` 未返回回答（退出码 Some(2)）")
                && !err_msg.contains("warning:")
        );
    }

    #[test]
    fn ask_question_hook_registration_and_unix_socket_bridge_work() {
        let base = temp_test_dir("rt");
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
        let hook_stdin = r#"{"hookEventName":"PreToolUse","conversationId":"conv-ask-1","toolCall":{"id":"call_123","name":"ask_question","args":{"questions":[{"question":"Pick DB","options":["SQLite","Postgres"],"is_multi_select":false}]}}}"#.to_string();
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
    }

    #[test]
    fn reap_expired_persistent_agy_workers_evicts_stale_and_keeps_fresh() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| (d.as_nanos() & 0xffff_ffff) as u32)
            .unwrap_or(0);
        let base = temp_test_dir("rt");
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();

        let script = "#!/usr/bin/env python3\nimport sys\nfor _ in sys.stdin:\n    pass\n";
        let mock_bin = write_exec_script(&base, "mock_warm_agy.py", script);

        let ws_str = ws.to_string_lossy().into_owned();
        let stale_id = format!("conv-reap-stale-{:x}-{:x}", std::process::id(), nonce);
        let fresh_id = format!("conv-reap-fresh-{:x}-{:x}", std::process::id(), nonce);

        // 1. Isolated pool verification with short TTL (works regardless of system uptime)
        let iso_pool: Mutex<HashMap<String, PersistentAgyWorker>> = Mutex::new(HashMap::new());
        let mut iso_stale = spawn_test_worker(&mock_bin, &stale_id, &ws_str);
        let iso_stale_child = Arc::clone(&iso_stale.child);
        iso_stale.last_used = Instant::now()
            .checked_sub(Duration::from_secs(2))
            .unwrap_or_else(Instant::now);

        let iso_fresh = spawn_test_worker(&mock_bin, &fresh_id, &ws_str);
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
            let w_stale = spawn_test_worker(&mock_bin, &stale_id, &ws_str);
            let global_stale_child = Arc::clone(&w_stale.child);
            let w_fresh = spawn_test_worker(&mock_bin, &fresh_id, &ws_str);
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
    }

    #[test]
    fn hooks_json_corrupt_or_non_object_never_clobbers_and_bom_and_spaces_work() {
        let base = temp_test_dir("rt");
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
    }

    #[test]
    fn atomic_write_bytes_concurrent_threads_leave_no_tmp_and_valid_json() {
        let base = temp_test_dir("rt");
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
        let base = temp_test_dir("rt");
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
        assert!(client.send_modal_overlay_json(
            &serde_json::from_str::<serde_json::Value>(r#"{"active":true,"col":5}"#).unwrap()
        ));

        srv_handle.join().unwrap();
        let got_max = state_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(got_max);

        let _ = fs::remove_file(&sock_path);
    }

    #[test]
    fn session_segments_clear_stitches_history_hides_secondary_rows_and_rolls_up_tokens() {
        let base = temp_test_dir("rt_seg");
        let mut store = SessionSegmentsStore::default();
        let (changed, prev) = store.clear_session("seg-root", "2026-12-18 12:00:00".into());
        assert!(changed);
        assert_eq!(prev.as_deref(), Some("seg-root"));
        assert!(store.is_awaiting_fresh_context("seg-root"));
        assert_eq!(store.effective_backend_id("seg-root"), None);

        let (changed_again, _) = store.clear_session("seg-root", "2026-12-18 12:01:00".into());
        assert!(!changed_again);

        write_brain_transcript(
            &base,
            "seg-root",
            concat!(
                r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","created_at":"2026-12-18T03:00:00Z","content":"第一段旧问题"}"#,
                "\n",
                r#"{"source":"MODEL","type":"PLANNER_RESPONSE","created_at":"2026-12-18T03:00:05Z","content":"第一段旧回答","input_tokens":12000,"cache_read_tokens":4000,"output_tokens":500}"#,
                "\n"
            ),
        );
        let sess = rt_sess(
            "seg-root",
            "分段记忆会话",
            "/tmp/ws_seg",
            "2026-12-18 11:00:00",
        );
        let tr_awaiting = load_session_transcript_with_segments_in_dir(
            Some(&base),
            &sess,
            "Gemini Hydrogen (High)",
            store.sessions.get("seg-root"),
        );
        assert_eq!(tr_awaiting.context_tokens, 0);
        assert!(!tr_awaiting.is_turn_pending);
        assert!(
            tr_awaiting
                .messages
                .iter()
                .any(|m| m.content == "第一段旧问题")
        );
        assert!(
            tr_awaiting
                .messages
                .iter()
                .any(|m| m.content == "第一段旧回答")
        );
        assert_eq!(
            tr_awaiting.messages.last().map(|m| m.content.as_str()),
            Some(CLEAR_MEMORY_DIVIDER_TEXT)
        );

        assert!(store.bind_active_backend("seg-root", "seg-fresh-2".into()));
        assert!(!store.is_awaiting_fresh_context("seg-root"));
        assert_eq!(store.effective_backend_id("seg-root"), Some("seg-fresh-2"));
        assert_eq!(
            store.all_backend_ids_for("seg-root"),
            vec!["seg-root".to_string(), "seg-fresh-2".to_string()]
        );

        let seg_file = SESSION_SEGMENTS_STORE.path_in_dir(&base);
        SESSION_SEGMENTS_STORE
            .write_to_path(&seg_file, &store)
            .unwrap();
        let reloaded = SESSION_SEGMENTS_STORE.read_from_path(&seg_file);
        assert_eq!(reloaded, store);

        write_brain_transcript(
            &base,
            "seg-fresh-2",
            concat!(
                r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","created_at":"2026-12-18T04:00:00Z","content":"清空后的新问题"}"#,
                "\n",
                r#"{"source":"MODEL","type":"PLANNER_RESPONSE","created_at":"2026-12-18T04:00:05Z","content":"全新上下文回答","input_tokens":800,"cache_read_tokens":200,"output_tokens":150}"#,
                "\n"
            ),
        );
        let tr_stitched = load_session_transcript_with_segments_in_dir(
            Some(&base),
            &sess,
            "Gemini Hydrogen (High)",
            reloaded.sessions.get("seg-root"),
        );
        assert_eq!(tr_stitched.context_tokens, 1000);
        let contents: Vec<&str> = tr_stitched
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect();
        let pos_old = contents.iter().position(|c| *c == "第一段旧回答").unwrap();
        let pos_div = contents
            .iter()
            .position(|c| *c == CLEAR_MEMORY_DIVIDER_TEXT)
            .unwrap();
        let pos_new = contents
            .iter()
            .position(|c| *c == "全新上下文回答")
            .unwrap();
        assert!(pos_old < pos_div && pos_div < pos_new);

        let db_path = base.join("conversation_summaries.db");
        {
            let conn = create_test_summaries_db(&db_path);
            conn.execute(
                "INSERT INTO conversation_summaries (conversation_id, title, preview, step_count, last_modified_time, workspace_uris, status, source, project_id, agent_name, parent_conversation_id, nesting_depth) VALUES ('seg-root', '分段记忆会话', 'old', 2, '2026-12-18T03:00:05Z', '[\"file:///tmp/ws_seg\"]', 'DONE', '', '', '', '', 0)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversation_summaries (conversation_id, title, preview, step_count, last_modified_time, workspace_uris, status, source, project_id, agent_name, parent_conversation_id, nesting_depth) VALUES ('seg-fresh-2', '新段标题', 'new', 2, '2026-12-18T04:05:00Z', '[\"file:///tmp/ws_seg\"]', 'DONE', '', '', '', '', 0)",
                [],
            )
            .unwrap();
        }
        let db_sessions = load_sessions_from_db_with_repairs(&db_path, false).unwrap();
        assert_eq!(db_sessions.len(), 1);
        assert_eq!(db_sessions[0].id, "seg-root");
        assert!(db_sessions[0].updated_at.contains("2026-12-18"));

        let summary = collect_token_usage_summary_in_dir(
            &base,
            &db_sessions,
            Some("seg-root"),
            "2026-12-18",
            "2026-12-12",
        );
        assert_eq!(summary.session_count, 1);
        assert_eq!(summary.per_session[0].session_id, "seg-root");
        assert_eq!(summary.per_session[0].totals.total(), 17_650);
        assert_eq!(summary.current_session.total(), 17_650);
    }

    #[test]
    fn agy_160_counted_quota_non_retryable_errors_carbon_rate_and_subcommand_cli() {
        let json = r#"{
            "groups": [
                {
                    "name": "Gemini Models",
                    "buckets": [
                        {"id": "gemini-weekly", "window": "weekly", "remaining_amount": 42, "reset_time": "2026-12-25T00:00:00Z"},
                        {"id": "gemini-5h", "window": "5h"}
                    ]
                },
                {
                    "name": "Claude and GPT models",
                    "buckets": [
                        {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 0.85},
                        {"id": "3p-5h", "window": "5h", "remaining_amount": 10}
                    ]
                }
            ]
        }"#;
        let q = parse_quota_from_json_str(json);
        assert!(q.has_any_bucket());
        assert_eq!(
            q.gemini_weekly.as_ref().and_then(|b| b.remaining_amount),
            Some(42)
        );
        assert_eq!(q.format_weekly("Gemini Hydrogen (High)", false), "42次");
        assert!(q.gemini_5h.as_ref().is_none_or(|b| !b.has_data()));
        assert_eq!(q.format_5h("Gemini Hydrogen (High)", false), "--");
        assert_eq!(q.format_weekly("Claude Opus 4.6", false), "85.0%");
        assert_eq!(q.format_5h("Claude Opus 4.6", false), "10次");

        for msg in [
            "NON_RETRYABLE_QUOTA_EXCEEDED: quota exhausted",
            "Run /logout to sign in with another account.",
            "error: /fork is not available in print mode",
            "PERMISSION_DENIED: access denied",
        ] {
            assert!(
                !is_transient_agy_network_error(msg),
                "must fail fast without retry: {msg}"
            );
        }

        let (carbon_in, carbon_cache, carbon_out) =
            api_rates_nanodollars_per_token("Gemini Carbon (High)");
        assert_eq!((carbon_in, carbon_cache, carbon_out), (2_000, 100, 10_000));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let base = temp_test_dir("rt_subcmd");
            let mock_bin = base.join("mock_agy.sh");
            fs::write(
                &mock_bin,
                "#!/bin/sh\nif [ \"$1\" = \"remote-control\" ]; then\n  printf '\\033[32mstatus: stopped\\033[0m\\n'\n  exit 0\nelse\n  echo 'mock error detail' >&2\n  exit 2\nfi\n",
            )
            .unwrap();
            fs::set_permissions(&mock_bin, fs::Permissions::from_mode(0o755)).unwrap();

            let ok = run_agy_subcommand_with_bin(
                &mock_bin,
                &["remote-control", "status"],
                Duration::from_secs(5),
            )
            .unwrap();
            assert_eq!(ok, "status: stopped");

            let err = run_agy_subcommand_with_bin(&mock_bin, &["logout"], Duration::from_secs(5))
                .unwrap_err();
            assert!(err.contains("mock error detail"), "err={err}");
        }
    }
}
