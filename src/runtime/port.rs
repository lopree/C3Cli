use crate::domain::{
    ArchiveStore, OrchestratorConfig, PinnedStore, SessionItem, SessionSegmentsStore, TodoItem,
    UiSettings, WindowDimensions,
};
use crate::runtime::sqlite_repo::generate_session_uuid;
#[cfg(not(test))]
use crate::runtime::{
    agy_pool::{
        alive_persistent_agy_worker_ids, evict_persistent_agy_worker,
        launch_session_cli_in_default_terminal, reap_expired_persistent_agy_workers,
        run_agy_subcommand_cli,
    },
    antigravity_config_dir,
    host_ipc::{enqueue_host_window_move, enqueue_host_window_resize},
    json_store::{
        ARCHIVE_STORE_FILE, COLLAPSED_WORKSPACES_STORE, LAST_SESSION_STORE, ORCHESTRATOR_STORE,
        OUTLINE_LABELS_STORE, PINNED_SESSIONS_STORE, PRIVATE_MODE_STORE, SESSION_MODELS_STORE,
        SESSION_SEGMENTS_STORE, TODOS_STORE, UI_SETTINGS_STORE, WINDOW_SIZE_STORE,
        save_default_model,
    },
    sqlite_repo::{
        create_session_in_storage, delete_session_in_storage, rename_session_in_storage,
    },
    transcript_tail::clear_quota_cache_file,
    workspace_scan::{cached_system_font_env, rename_artifact_on_disk},
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn make_hermetic_session(workspace: &str, title: &str) -> SessionItem {
    SessionItem {
        id: generate_session_uuid(),
        title: title.to_string(),
        preview: String::new(),
        workspace: workspace.to_string(),
        updated_at: crate::domain::now_local_datetime_str(),
    }
}

macro_rules! define_runtime_port {
    ($(fn $name:ident(&self $(, $arg:ident : $ty:ty)*) $(-> $ret:ty)? $def:block)*) => {
        /// Side-effect boundary isolating `state` from real disk I/O, OS launchers, and external processes.
        pub trait RuntimePort {
            $(fn $name(&self $(, $arg: $ty)*) $(-> $ret)? $def)*
        }
        impl RuntimePort for AppRuntime {
            $(fn $name(&self $(, $arg: $ty)*) $(-> $ret)? { self.port().$name($($arg),*) })*
        }
    };
}

define_runtime_port! {
    fn is_live(&self) -> bool { false }
    fn save_pinned(&self, _store: &PinnedStore) {}
    fn save_collapsed_workspaces(&self, _collapsed: &HashSet<String>) {}
    fn save_archive(&self, _store: &ArchiveStore) {}
    fn save_private_mode(&self, _session_ids: &HashSet<String>, _workspaces: &HashSet<String>) {}
    fn save_window_dims(&self, _dims: WindowDimensions) {}
    fn save_ui_settings(&self, _settings: &UiSettings) {}
    fn save_session_models(&self, _models: &HashMap<String, String>) {}
    fn save_default_model(&self, _model: &str) {}
    fn save_orchestrator_config(&self, _cfg: &OrchestratorConfig) {}
    fn save_todos(&self, _items: &[TodoItem]) {}
    fn save_outline_labels(&self, _labels: &HashMap<String, HashMap<usize, String>>) {}
    fn save_session_segments(&self, _store: &SessionSegmentsStore) {}
    fn save_last_session(&self, _session_id: &str) {}
    fn rename_session(&self, _session_id: &str, _new_title: &str) {}
    fn delete_session(&self, _session_id: &str) {}
    fn create_session(&self, workspace: &str, title: &str) -> SessionItem { make_hermetic_session(workspace, title) }
    fn evict_worker(&self, _session_id: &str) {}
    fn reap_idle_workers(&self) -> Vec<String> { Vec::new() }
    fn alive_workers(&self) -> HashSet<String> { HashSet::new() }
    fn run_agy_subcommand(&self, _args: &[&str], _timeout: Duration) -> Result<String, String> { Ok(String::new()) }
    fn clear_quota_cache(&self) {}
    fn enqueue_window_move(&self, _dx: i32, _dy: i32) {}
    fn enqueue_window_resize(&self, _dims: WindowDimensions) {}
    fn launch_cli(&self, _workspace: &str, _agy_bin: PathBuf, _agy_args: Vec<String>) {}
    fn rename_artifact(&self, old_path: &Path, new_name: &str) -> Result<PathBuf, String> {
        Ok(old_path.parent().unwrap_or_else(|| Path::new(".")).join(crate::domain::validate_artifact_filename(new_name)?))
    }
    fn global_config_dir(&self) -> Option<PathBuf> { None }
    fn system_mono_font(&self) -> String { "monospace".into() }
    fn has_lxgw_font(&self) -> bool { false }
}

/// Production runtime performing real atomic persistence and OS/process interactions.
/// Compile-time excluded under `#[cfg(test)]` so unit tests can never construct it.
#[cfg(not(test))]
#[derive(Debug, Clone, Copy, Default)]
pub struct LiveRuntime;

#[cfg(not(test))]
#[rustfmt::skip]
impl RuntimePort for LiveRuntime {
    fn is_live(&self) -> bool { true }
    fn save_pinned(&self, s: &PinnedStore) { let _ = PINNED_SESSIONS_STORE.save(s); }
    fn save_collapsed_workspaces(&self, c: &HashSet<String>) { let _ = COLLAPSED_WORKSPACES_STORE.save(c); }
    fn save_archive(&self, s: &ArchiveStore) { let _ = ARCHIVE_STORE_FILE.save(s); }
    fn save_private_mode(&self, s: &HashSet<String>, w: &HashSet<String>) { let _ = PRIVATE_MODE_STORE.save(&(s.clone(), w.clone())); }
    fn save_window_dims(&self, d: WindowDimensions) { let _ = WINDOW_SIZE_STORE.save(&d); }
    fn save_ui_settings(&self, s: &UiSettings) { let _ = UI_SETTINGS_STORE.save(s); }
    fn save_session_models(&self, m: &HashMap<String, String>) { let _ = SESSION_MODELS_STORE.save(m); }
    fn save_default_model(&self, m: &str) { let _ = save_default_model(m); }
    fn save_orchestrator_config(&self, c: &OrchestratorConfig) { let _ = ORCHESTRATOR_STORE.save(c); }
    fn save_todos(&self, i: &[TodoItem]) { let _ = TODOS_STORE.save(i); }
    fn save_outline_labels(&self, l: &HashMap<String, HashMap<usize, String>>) { let _ = OUTLINE_LABELS_STORE.save(l); }
    fn save_session_segments(&self, s: &SessionSegmentsStore) { let _ = SESSION_SEGMENTS_STORE.save(s); }
    fn save_last_session(&self, id: &str) { let _ = LAST_SESSION_STORE.save(id); }
    fn rename_session(&self, id: &str, t: &str) { let _ = rename_session_in_storage(id, t); }
    fn delete_session(&self, id: &str) { let _ = delete_session_in_storage(id); }
    fn create_session(&self, ws: &str, t: &str) -> SessionItem { create_session_in_storage(ws, t).unwrap_or_else(|_| make_hermetic_session(ws, t)) }
    fn evict_worker(&self, id: &str) { evict_persistent_agy_worker(id); }
    fn reap_idle_workers(&self) -> Vec<String> { reap_expired_persistent_agy_workers() }
    fn alive_workers(&self) -> HashSet<String> { alive_persistent_agy_worker_ids() }
    fn run_agy_subcommand(&self, args: &[&str], timeout: Duration) -> Result<String, String> { run_agy_subcommand_cli(args, timeout) }
    fn clear_quota_cache(&self) { clear_quota_cache_file(); }
    fn enqueue_window_move(&self, dx: i32, dy: i32) { enqueue_host_window_move(dx, dy); }
    fn enqueue_window_resize(&self, d: WindowDimensions) { enqueue_host_window_resize(d); }
    fn launch_cli(&self, ws: &str, bin: PathBuf, args: Vec<String>) { launch_session_cli_in_default_terminal(ws, bin, args); }
    fn rename_artifact(&self, old: &Path, new_name: &str) -> Result<PathBuf, String> { rename_artifact_on_disk(old, new_name) }
    fn global_config_dir(&self) -> Option<PathBuf> { antigravity_config_dir() }
    fn system_mono_font(&self) -> String { cached_system_font_env().0.clone() }
    fn has_lxgw_font(&self) -> bool { cached_system_font_env().1 }
}

/// Zero-I/O hermetic runtime used exclusively in tests and `--smoke-test`.
#[derive(Debug, Clone, Copy, Default)]
pub struct HermeticRuntime;
impl RuntimePort for HermeticRuntime {}

/// Zero-overhead dispatch enum binding `App` to `LiveRuntime` (prod only) or `HermeticRuntime`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppRuntime {
    #[cfg(not(test))]
    Live,
    Hermetic,
}

impl AppRuntime {
    #[cfg(not(test))]
    pub fn live() -> Self {
        Self::Live
    }
    pub fn hermetic() -> Self {
        Self::Hermetic
    }
    #[inline]
    fn port(&self) -> &dyn RuntimePort {
        match self {
            #[cfg(not(test))]
            Self::Live => &LiveRuntime,
            Self::Hermetic => &HermeticRuntime,
        }
    }
}
