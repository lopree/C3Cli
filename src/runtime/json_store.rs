use crate::domain::{
    ArchiveStore, DiscoveredAgyModel, FxRatesSnapshot, OrchestratorConfig, PrivateModeConfig,
    TodoItem, UiSettings, WindowDimensions, is_orchestrator_model,
    orchestrator_variant_to_planner_family, prune_expired_todos, split_model_and_tier,
};
use crate::runtime::antigravity_cli_dir;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(not(test))]
use std::sync::{Mutex, OnceLock};

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Atomically writes `bytes` to `path` via a unique same-directory temp file (`write_all` +
/// `sync_data` + `rename`), removing the temp file on any failure.
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let base_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("atomic");
    let pid = std::process::id();

    let (mut file, tmp_path) = loop {
        let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".{base_name}.tmp.{pid}.{seq}");
        let candidate = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join(&tmp_name),
            _ => PathBuf::from(&tmp_name),
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => break (f, candidate),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    };

    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_data()) {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    drop(file);

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

pub(crate) fn load_json_opt<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim_start_matches('\u{FEFF}');
    serde_json::from_str::<T>(trimmed).ok()
}

pub(crate) fn load_json_or_default<T: DeserializeOwned + Default>(path: &Path) -> T {
    load_json_opt(path).unwrap_or_default()
}

pub(crate) fn save_json_atomic<T: Serialize + ?Sized>(path: &Path, value: &T) -> io::Result<()> {
    let mut buf = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    buf.push(b'\n');
    atomic_write_bytes(path, &buf)
}

pub(crate) fn save_json_compact_atomic<T: Serialize + ?Sized>(
    path: &Path,
    value: &T,
) -> io::Result<()> {
    let buf = serde_json::to_vec(value).map_err(io::Error::other)?;
    atomic_write_bytes(path, &buf)
}

/// Table-driven typed JSON file store anchored under `~/.gemini/antigravity-cli/`.
pub struct JsonStore<T> {
    pub filename: &'static str,
    _marker: std::marker::PhantomData<fn() -> T>,
}

impl<T> JsonStore<T> {
    pub const fn new(filename: &'static str) -> Self {
        Self {
            filename,
            _marker: std::marker::PhantomData,
        }
    }

    pub fn path(&self) -> Option<PathBuf> {
        antigravity_cli_dir().map(|d| d.join(self.filename))
    }

    pub fn path_in_dir(&self, base_dir: &Path) -> PathBuf {
        base_dir.join(self.filename)
    }
}

impl<T: DeserializeOwned> JsonStore<T> {
    pub fn read_from_path(&self, path: &Path) -> Option<T> {
        load_json_opt(path)
    }

    #[allow(dead_code)]
    pub fn load(&self) -> Option<T> {
        let path = self.path()?;
        self.read_from_path(&path)
    }
}

impl<T: DeserializeOwned + Default> JsonStore<T> {
    pub fn read_or_default_from_path(&self, path: &Path) -> T {
        load_json_or_default(path)
    }

    #[allow(dead_code)]
    pub fn load_or_default(&self) -> T {
        self.path()
            .map(|p| self.read_or_default_from_path(&p))
            .unwrap_or_default()
    }
}

impl<T: Serialize> JsonStore<T> {
    pub fn write_to_path(&self, path: &Path, value: &T) -> io::Result<()> {
        save_json_atomic(path, value)
    }

    #[allow(dead_code)]
    pub fn save(&self, value: &T) -> io::Result<()> {
        let path = self
            .path()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
        self.write_to_path(&path, value)
    }
}

/// Table-driven JSON array store persisting `HashSet<String>` deterministically sorted.
pub struct JsonStringSetStore {
    pub filename: &'static str,
}

impl JsonStringSetStore {
    pub const fn new(filename: &'static str) -> Self {
        Self { filename }
    }

    pub fn path(&self) -> Option<PathBuf> {
        antigravity_cli_dir().map(|d| d.join(self.filename))
    }

    pub fn read_from_path(&self, path: &Path) -> HashSet<String> {
        load_json_opt::<Vec<String>>(path)
            .map(|v| v.into_iter().collect())
            .unwrap_or_default()
    }

    pub fn write_to_path(&self, path: &Path, items: &HashSet<String>) -> io::Result<()> {
        let ordered: BTreeSet<&String> = items.iter().collect();
        save_json_atomic(path, &ordered)
    }

    pub fn load(&self) -> HashSet<String> {
        self.path()
            .map(|p| self.read_from_path(&p))
            .unwrap_or_default()
    }

    pub fn save(&self, items: &HashSet<String>) -> io::Result<()> {
        let path = self
            .path()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
        self.write_to_path(&path, items)
    }
}

pub const PINNED_SESSIONS_STORE: JsonStringSetStore =
    JsonStringSetStore::new("ratatui_pinned_sessions.json");
pub const COLLAPSED_WORKSPACES_STORE: JsonStringSetStore =
    JsonStringSetStore::new("ratatui_collapsed_workspaces.json");
pub const ARCHIVE_STORE_FILE: JsonStore<ArchiveStore> =
    JsonStore::new("ratatui_archived_sessions.json");
pub const SESSION_MODELS_STORE: JsonStore<HashMap<String, String>> =
    JsonStore::new("ratatui_session_models.json");
pub const PRIVATE_MODE_STORE: JsonStore<PrivateModeConfig> =
    JsonStore::new("ratatui_private_mode.json");
pub const WINDOW_SIZE_STORE: JsonStore<WindowDimensions> =
    JsonStore::new("ratatui_window_size.json");
pub const LAST_SESSION_STORE: JsonStore<serde_json::Value> =
    JsonStore::new("ratatui_last_session.json");
pub const UI_SETTINGS_STORE: JsonStore<serde_json::Value> = JsonStore::new("ui_settings.json");
pub const TODOS_STORE: JsonStore<Vec<TodoItem>> = JsonStore::new("ratatui_todos.json");
pub const CUSTOM_TITLES_STORE: JsonStore<BTreeMap<String, String>> =
    JsonStore::new("ratatui_session_titles.json");
pub const OUTLINE_LABELS_STORE: JsonStore<serde_json::Value> =
    JsonStore::new("ratatui_outline_labels.json");
pub const FX_CACHE_STORE: JsonStore<FxRatesSnapshot> = JsonStore::new("ratatui_fx_cache.json");
#[cfg_attr(test, allow(dead_code))]
pub const MODELS_CACHE_STORE: JsonStore<Vec<DiscoveredAgyModel>> =
    JsonStore::new("ratatui_models_cache.json");
pub const QUOTA_CACHE_STORE: JsonStore<serde_json::Value> =
    JsonStore::new("ratatui_quota_cache.json");

pub fn load_default_model() -> String {
    let Some(path) = antigravity_cli_dir().map(|d| d.join("settings.json")) else {
        return "Gemini".into();
    };
    let Some(val) = load_json_opt::<serde_json::Value>(&path) else {
        return "Gemini".into();
    };
    val.get("model")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Gemini")
        .to_string()
}

#[cfg(not(test))]
static DISCOVERED_MODELS_CACHE: OnceLock<Mutex<Vec<DiscoveredAgyModel>>> = OnceLock::new();

#[cfg(not(test))]
pub(crate) fn discovered_models_cache_path() -> Option<PathBuf> {
    MODELS_CACHE_STORE.path()
}

#[cfg(not(test))]
pub(crate) fn load_discovered_models_from_disk() -> Vec<DiscoveredAgyModel> {
    let Some(path) = discovered_models_cache_path() else {
        return Vec::new();
    };
    load_json_or_default(&path)
}

/// Populates the in-memory dynamic model registry once from `~/.gemini/antigravity-cli/ratatui_models_cache.json`.
#[cfg(not(test))]
pub fn init_discovered_models_from_cache() {
    DISCOVERED_MODELS_CACHE.get_or_init(|| Mutex::new(load_discovered_models_from_disk()));
}

pub(crate) fn current_discovered_models() -> Vec<DiscoveredAgyModel> {
    #[cfg(test)]
    {
        Vec::new()
    }
    #[cfg(not(test))]
    {
        let cell =
            DISCOVERED_MODELS_CACHE.get_or_init(|| Mutex::new(load_discovered_models_from_disk()));
        cell.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

/// Updates the in-memory dynamic model registry and persists it to `ratatui_models_cache.json`.
pub fn store_discovered_models_cache(models: &[DiscoveredAgyModel]) {
    #[cfg(not(test))]
    if !models.is_empty() {
        let cell = DISCOVERED_MODELS_CACHE.get_or_init(|| Mutex::new(Vec::new()));
        if let Ok(mut guard) = cell.lock() {
            *guard = models.to_vec();
        }
        if let Some(path) = discovered_models_cache_path() {
            let _ = save_json_atomic(&path, models);
        }
    }
    #[cfg(test)]
    let _ = models;
}

pub fn load_orchestrator_config_from_path(path: &Path) -> OrchestratorConfig {
    let mut cfg = OrchestratorConfig::default();
    let Ok(raw) = fs::read_to_string(path) else {
        return cfg;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return cfg;
    };
    if let Some(model_str) = val.get("model").and_then(|v| v.as_str())
        && is_orchestrator_model(model_str)
        && let (_, Some(variant)) = split_model_and_tier(model_str)
    {
        let fam = orchestrator_variant_to_planner_family(variant);
        cfg.planner = format!("{fam} (High)");
    }
    if let Some(orch) = val.get("orchestrator").and_then(|v| v.as_object()) {
        if let Some(p) = orch.get("planner").and_then(|v| v.as_str()).map(str::trim)
            && !p.is_empty()
        {
            cfg.planner = p.to_string();
        }
        if let Some(e) = orch.get("executor").and_then(|v| v.as_str()).map(str::trim)
            && !e.is_empty()
        {
            cfg.executor = e.to_string();
        }
    }
    cfg
}

pub fn load_orchestrator_config() -> OrchestratorConfig {
    antigravity_cli_dir()
        .map(|d| load_orchestrator_config_from_path(&d.join("settings.json")))
        .unwrap_or_default()
}

pub fn save_orchestrator_config_to_path(path: &Path, cfg: &OrchestratorConfig) -> io::Result<()> {
    let mut root = if path.exists() {
        load_json_opt::<serde_json::Value>(path).unwrap_or_else(|| serde_json::json!({}))
    } else {
        serde_json::json!({})
    };

    if let Some(obj) = root.as_object_mut() {
        obj.insert(
            "orchestrator".to_string(),
            serde_json::json!({
                "planner": cfg.planner,
                "executor": cfg.executor,
            }),
        );
        save_json_atomic(path, &root)?;
    }
    Ok(())
}

pub fn save_orchestrator_config(cfg: &OrchestratorConfig) -> io::Result<()> {
    let Some(path) = antigravity_cli_dir().map(|d| d.join("settings.json")) else {
        return Ok(());
    };
    save_orchestrator_config_to_path(&path, cfg)
}

/// Persists the chosen default model into `~/.gemini/antigravity-cli/settings.json` without losing other keys.
pub fn save_default_model(new_model: &str) -> io::Result<()> {
    let Some(path) = antigravity_cli_dir().map(|d| d.join("settings.json")) else {
        return Ok(());
    };
    let mut root = if path.exists() {
        load_json_opt::<serde_json::Value>(&path).unwrap_or_else(|| serde_json::json!({}))
    } else {
        serde_json::json!({})
    };

    if let Some(obj) = root.as_object_mut() {
        obj.insert(
            "model".to_string(),
            serde_json::Value::String(new_model.to_string()),
        );
        save_json_atomic(&path, &root)?;
    }
    Ok(())
}

pub fn load_custom_session_titles_in_dir(base_dir: &Path) -> BTreeMap<String, String> {
    let path = CUSTOM_TITLES_STORE.path_in_dir(base_dir);
    let Some(parsed) = CUSTOM_TITLES_STORE.read_from_path(&path) else {
        return BTreeMap::new();
    };
    parsed
        .into_iter()
        .filter_map(|(k, v)| {
            let kt = k.trim();
            let vt = v.trim();
            if kt.is_empty() || vt.is_empty() {
                None
            } else {
                Some((kt.to_string(), vt.to_string()))
            }
        })
        .collect()
}

pub fn save_custom_session_titles_in_dir(
    base_dir: &Path,
    titles: &BTreeMap<String, String>,
) -> io::Result<()> {
    CUSTOM_TITLES_STORE.write_to_path(&CUSTOM_TITLES_STORE.path_in_dir(base_dir), titles)
}

/// Returns `~/.gemini/antigravity-cli/ratatui_outline_labels.json` storing custom outline labels per session & turn.
pub fn custom_outline_labels_path() -> Option<PathBuf> {
    OUTLINE_LABELS_STORE.path()
}

pub fn load_custom_outline_labels_from_path(
    path: &Path,
) -> HashMap<String, HashMap<usize, String>> {
    let Some(parsed) = load_json_opt::<HashMap<String, HashMap<String, String>>>(path) else {
        return HashMap::new();
    };
    parsed
        .into_iter()
        .filter_map(|(sid, turns)| {
            let sid_t = sid.trim();
            if sid_t.is_empty() {
                return None;
            }
            let mapped: HashMap<usize, String> = turns
                .into_iter()
                .filter_map(|(idx_str, lbl)| {
                    let idx = idx_str.trim().parse::<usize>().ok()?;
                    let cleaned = lbl.split_whitespace().collect::<Vec<_>>().join(" ");
                    if cleaned.is_empty() {
                        None
                    } else {
                        Some((idx, cleaned))
                    }
                })
                .collect();
            if mapped.is_empty() {
                None
            } else {
                Some((sid_t.to_string(), mapped))
            }
        })
        .collect()
}

pub fn save_custom_outline_labels_to_path(
    path: &Path,
    labels: &HashMap<String, HashMap<usize, String>>,
) -> io::Result<()> {
    let ordered: BTreeMap<&str, BTreeMap<usize, &str>> = labels
        .iter()
        .filter(|(_, m)| !m.is_empty())
        .map(|(sid, turns)| {
            let inner: BTreeMap<usize, &str> =
                turns.iter().map(|(&idx, v)| (idx, v.as_str())).collect();
            (sid.as_str(), inner)
        })
        .collect();
    save_json_atomic(path, &ordered)
}

#[cfg_attr(test, allow(dead_code))]
pub fn load_custom_outline_labels() -> HashMap<String, HashMap<usize, String>> {
    custom_outline_labels_path()
        .map(|p| load_custom_outline_labels_from_path(&p))
        .unwrap_or_default()
}

#[cfg_attr(test, allow(dead_code))]
pub fn save_custom_outline_labels(
    labels: &HashMap<String, HashMap<usize, String>>,
) -> io::Result<()> {
    let Some(path) = custom_outline_labels_path() else {
        return Ok(());
    };
    save_custom_outline_labels_to_path(&path, labels)
}

/// Loads pinned session IDs from `~/.gemini/antigravity-cli/ratatui_pinned_sessions.json`.
pub fn load_pinned_session_ids() -> HashSet<String> {
    PINNED_SESSIONS_STORE.load()
}

/// Persists pinned session IDs atomically into `~/.gemini/antigravity-cli/ratatui_pinned_sessions.json`.
pub fn save_pinned_session_ids(pinned: &HashSet<String>) -> io::Result<()> {
    PINNED_SESSIONS_STORE.save(pinned)
}

#[cfg(test)]
pub fn read_collapsed_workspaces_from_path(path: &Path) -> HashSet<String> {
    COLLAPSED_WORKSPACES_STORE.read_from_path(path)
}

#[cfg(test)]
pub fn write_collapsed_workspaces_to_path(
    path: &Path,
    collapsed: &HashSet<String>,
) -> io::Result<()> {
    COLLAPSED_WORKSPACES_STORE.write_to_path(path, collapsed)
}

/// Loads collapsed workspace paths from `~/.gemini/antigravity-cli/ratatui_collapsed_workspaces.json`.
pub fn load_collapsed_workspaces() -> HashSet<String> {
    COLLAPSED_WORKSPACES_STORE.load()
}

/// Persists collapsed workspace paths to `~/.gemini/antigravity-cli/ratatui_collapsed_workspaces.json`.
pub fn save_collapsed_workspaces(collapsed: &HashSet<String>) -> io::Result<()> {
    COLLAPSED_WORKSPACES_STORE.save(collapsed)
}

/// Returns `ratatui_archived_sessions.json` path storing archived session IDs and virtual folders.
pub fn archived_sessions_path() -> Option<PathBuf> {
    ARCHIVE_STORE_FILE.path()
}

pub fn read_archive_store_from_path(path: &Path) -> ArchiveStore {
    let Ok(raw) = fs::read_to_string(path) else {
        return ArchiveStore::default();
    };
    if let Ok(mut store) = serde_json::from_str::<ArchiveStore>(&raw) {
        store.normalize();
        return store;
    }
    if let Ok(ids) = serde_json::from_str::<Vec<String>>(&raw) {
        return ArchiveStore {
            archived_ids: ids.into_iter().collect(),
            folders: Vec::new(),
            session_folders: BTreeMap::new(),
        };
    }
    ArchiveStore::default()
}

pub fn write_archive_store_to_path(path: &Path, store: &ArchiveStore) -> io::Result<()> {
    let mut normalized = store.clone();
    normalized.normalize();
    save_json_atomic(path, &normalized)
}

/// Loads `ArchiveStore` from `~/.gemini/antigravity-cli/ratatui_archived_sessions.json`.
pub fn load_archive_store() -> ArchiveStore {
    let Some(path) = archived_sessions_path() else {
        return ArchiveStore::default();
    };
    read_archive_store_from_path(&path)
}

/// Persists `ArchiveStore` into `~/.gemini/antigravity-cli/ratatui_archived_sessions.json`.
pub fn save_archive_store(store: &ArchiveStore) -> io::Result<()> {
    let path = archived_sessions_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_archive_store_to_path(&path, store)
}

#[cfg(test)]
pub fn read_archived_session_ids_from_path(path: &Path) -> HashSet<String> {
    read_archive_store_from_path(path)
        .archived_ids
        .into_iter()
        .collect()
}

#[cfg(test)]
pub fn write_archived_session_ids_to_path(
    path: &Path,
    archived: &HashSet<String>,
) -> io::Result<()> {
    let ordered: BTreeSet<&String> = archived.iter().collect();
    save_json_atomic(path, &ordered)
}

/// Returns `ratatui_session_models.json` path storing per-session explicit model selections.
pub fn session_models_path() -> Option<PathBuf> {
    SESSION_MODELS_STORE.path()
}

pub fn read_session_models_from_path(path: &Path) -> HashMap<String, String> {
    SESSION_MODELS_STORE.read_or_default_from_path(path)
}

pub fn write_session_models_to_path(
    path: &Path,
    models: &HashMap<String, String>,
) -> io::Result<()> {
    let ordered: BTreeMap<&String, &String> = models.iter().collect();
    save_json_atomic(path, &ordered)
}

/// Loads persisted per-session model selections from `~/.gemini/antigravity-cli/ratatui_session_models.json`.
pub fn load_session_models() -> HashMap<String, String> {
    let Some(path) = session_models_path() else {
        return HashMap::new();
    };
    read_session_models_from_path(&path)
}

/// Persists per-session model selections into `~/.gemini/antigravity-cli/ratatui_session_models.json`.
pub fn save_session_models(models: &HashMap<String, String>) -> io::Result<()> {
    let path = session_models_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_session_models_to_path(&path, models)
}

/// Returns `ratatui_private_mode.json` path storing private session IDs and workspace paths.
pub fn private_mode_path() -> Option<PathBuf> {
    PRIVATE_MODE_STORE.path()
}

pub fn read_private_mode_from_path(path: &Path) -> (HashSet<String>, HashSet<String>) {
    let Some(cfg) = PRIVATE_MODE_STORE.read_from_path(path) else {
        return (HashSet::new(), HashSet::new());
    };
    (
        cfg.session_ids.into_iter().collect(),
        cfg.workspaces.into_iter().collect(),
    )
}

pub fn write_private_mode_to_path(
    path: &Path,
    session_ids: &HashSet<String>,
    workspaces: &HashSet<String>,
) -> io::Result<()> {
    let cfg = PrivateModeConfig {
        session_ids: session_ids.iter().cloned().collect(),
        workspaces: workspaces.iter().cloned().collect(),
    };
    PRIVATE_MODE_STORE.write_to_path(path, &cfg)
}

/// Loads Private Mode session IDs and workspace paths from `~/.gemini/antigravity-cli/ratatui_private_mode.json`.
#[cfg_attr(test, allow(dead_code))]
pub fn load_private_mode() -> (HashSet<String>, HashSet<String>) {
    let Some(path) = private_mode_path() else {
        return (HashSet::new(), HashSet::new());
    };
    read_private_mode_from_path(&path)
}

/// Persists Private Mode session IDs and workspace paths to `~/.gemini/antigravity-cli/ratatui_private_mode.json`.
pub fn save_private_mode(
    session_ids: &HashSet<String>,
    workspaces: &HashSet<String>,
) -> io::Result<()> {
    let path = private_mode_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_private_mode_to_path(&path, session_ids, workspaces)
}

/// Returns `ratatui_window_size.json` path storing last user-adjusted terminal dimensions.
pub fn window_size_path() -> Option<PathBuf> {
    WINDOW_SIZE_STORE.path()
}

pub fn read_window_dimensions_from_path(path: &Path) -> Option<WindowDimensions> {
    let parsed = WINDOW_SIZE_STORE.read_from_path(path)?;
    Some(WindowDimensions::clamped(parsed.columns, parsed.lines))
}

pub fn write_window_dimensions_to_path(path: &Path, dims: WindowDimensions) -> io::Result<()> {
    let clamped = WindowDimensions::clamped(dims.columns, dims.lines);
    WINDOW_SIZE_STORE.write_to_path(path, &clamped)
}

pub fn load_window_dimensions() -> Option<WindowDimensions> {
    let path = window_size_path()?;
    read_window_dimensions_from_path(&path)
}

pub fn load_window_dimensions_or_default() -> WindowDimensions {
    load_window_dimensions().unwrap_or_default()
}

pub fn save_window_dimensions(dims: WindowDimensions) -> io::Result<()> {
    let path = window_size_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_window_dimensions_to_path(&path, dims)
}

/// Returns `ratatui_last_session.json` path storing the most recently active session ID.
pub fn last_session_path() -> Option<PathBuf> {
    LAST_SESSION_STORE.path()
}

pub fn read_last_session_from_path(path: &Path) -> Option<String> {
    let val = load_json_opt::<serde_json::Value>(path)?;
    val.get("session_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

pub fn write_last_session_to_path(path: &Path, session_id: &str) -> io::Result<()> {
    let trimmed = session_id.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let payload = serde_json::json!({
        "session_id": trimmed,
    });
    save_json_atomic(path, &payload)
}

pub fn load_last_session_id() -> Option<String> {
    let path = last_session_path()?;
    read_last_session_from_path(&path)
}

pub fn save_last_session_id(session_id: &str) -> io::Result<()> {
    let path = last_session_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_last_session_to_path(&path, session_id)
}

pub fn ui_settings_path() -> Option<PathBuf> {
    UI_SETTINGS_STORE.path()
}

pub fn read_ui_settings_from_path(path: &Path) -> UiSettings {
    let mut cfg = UiSettings::default();
    let Some(val) = load_json_opt::<serde_json::Value>(path) else {
        return cfg;
    };
    if let Some(theme_id) = val.get("theme_id").and_then(|v| v.as_str()) {
        cfg.theme_preset = crate::theme::ThemePreset::from_id(theme_id);
    }
    if let Some(font) = val
        .get("font_family")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cfg.font_family = font.to_string();
    }
    if let Some(sz) = val.get("font_size").and_then(|v| v.as_u64()) {
        cfg.font_size = (sz as u16).clamp(8, 20);
    }
    if let Some(tips) = val.get("show_help_tips").and_then(|v| v.as_bool()) {
        cfg.show_help_tips = tips;
    }
    cfg.normalized()
}

pub fn ui_settings_payload_json(settings: &UiSettings) -> serde_json::Value {
    let norm = settings.clone().normalized();
    let theme = norm.theme_preset.theme();
    serde_json::json!({
        "theme_id": norm.theme_preset.id(),
        "bg_hex": theme.bg_hex(),
        "fg_hex": theme.fg_hex(),
        "is_light": theme.is_light,
        "font_family": norm.font_family,
        "font_size": norm.font_size,
        "show_help_tips": norm.show_help_tips,
    })
}

pub fn write_ui_settings_to_path(path: &Path, settings: &UiSettings) -> io::Result<()> {
    let payload = ui_settings_payload_json(settings);
    save_json_atomic(path, &payload)
}

pub fn load_ui_settings() -> UiSettings {
    ui_settings_path()
        .map(|p| read_ui_settings_from_path(&p))
        .unwrap_or_default()
}

pub fn save_ui_settings(settings: &UiSettings) -> io::Result<()> {
    let path = ui_settings_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_ui_settings_to_path(&path, settings)
}

/// Returns `~/.gemini/antigravity-cli/ratatui_todos.json` path.
pub fn todos_path() -> Option<PathBuf> {
    TODOS_STORE.path()
}

/// Reads TODO items from `path` and filters out any entries not matching `today`.
pub fn read_todos_from_path(path: &Path, today: &str) -> (Vec<TodoItem>, bool) {
    let Some(mut items) = load_json_opt::<Vec<TodoItem>>(path) else {
        return (Vec::new(), false);
    };
    let changed = prune_expired_todos(&mut items, today);
    (items, changed)
}

/// Atomically writes TODO items to `path`.
pub fn write_todos_to_path(path: &Path, items: &[TodoItem]) -> io::Result<()> {
    save_json_atomic(path, items)
}

/// Loads today's active TODO list, cleaning up yesterday's expired items on disk if needed.
pub fn load_today_todos(today: &str) -> Vec<TodoItem> {
    let Some(path) = todos_path() else {
        return Vec::new();
    };
    let (items, expired) = read_todos_from_path(&path, today);
    if expired {
        let _ = write_todos_to_path(&path, &items);
    }
    items
}

/// Saves today's TODO list to disk.
pub fn save_today_todos(items: &[TodoItem]) -> io::Result<()> {
    let path = todos_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
    write_todos_to_path(&path, items)
}

pub(crate) fn fx_cache_path() -> Option<PathBuf> {
    FX_CACHE_STORE.path()
}

pub(crate) fn load_fx_rates_cache_from_path(path: &Path) -> Option<FxRatesSnapshot> {
    let snap = FX_CACHE_STORE.read_from_path(path)?;
    let all_valid = [snap.usd, snap.jpy, snap.aud, snap.try_rate, snap.ars]
        .into_iter()
        .all(|v| v.is_finite() && v > 0.0);
    all_valid.then_some(snap)
}

pub(crate) fn save_fx_rates_cache_to_path(path: &Path, snap: &FxRatesSnapshot) -> io::Result<()> {
    FX_CACHE_STORE.write_to_path(path, snap)
}

#[cfg_attr(test, allow(dead_code))]
pub fn load_fx_rates_cache() -> Option<FxRatesSnapshot> {
    let path = fx_cache_path()?;
    load_fx_rates_cache_from_path(&path)
}
