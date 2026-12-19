#![cfg_attr(test, allow(dead_code))]

use crate::domain::{
    ArchiveStore, DiscoveredAgyModel, FxRatesSnapshot, OrchestratorConfig, PinnedStore,
    PrivateModeConfig, SessionSegmentsStore, TodoItem, UiSettings, WindowDimensions,
    canonicalize_model_display, is_orchestrator_model, orchestrator_variant_to_planner_family,
    prune_expired_todos, split_model_and_tier,
};
use crate::runtime::antigravity_cli_dir;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(not(test))]
use std::sync::{Mutex, OnceLock};

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Atomically writes `bytes` to `path` via a unique same-directory temp file (`write_all` + `sync_data` + `rename`).
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(p) = parent {
        fs::create_dir_all(p)?;
    }
    let base = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("atomic");
    let pid = std::process::id();
    let (mut file, tmp) = loop {
        let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let name = format!(".{base}.tmp.{pid}.{seq}");
        let cand = parent.map_or_else(|| PathBuf::from(&name), |p| p.join(&name));
        match OpenOptions::new().write(true).create_new(true).open(&cand) {
            Ok(f) => break (f, cand),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let res = file.write_all(bytes).and_then(|()| file.sync_data());
    drop(file);
    res.and_then(|()| fs::rename(&tmp, path)).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

pub(crate) fn load_json_opt<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(raw.trim_start_matches('\u{FEFF}')).ok()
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
    v: &T,
) -> io::Result<()> {
    atomic_write_bytes(path, &serde_json::to_vec(v).map_err(io::Error::other)?)
}
fn json_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}
fn update_settings_key(path: &Path, key: &str, val: Value) -> io::Result<()> {
    let mut root = load_json_opt::<Value>(path).unwrap_or_else(|| json!({}));
    if let Some(obj) = root.as_object_mut() {
        obj.insert(key.into(), val);
        save_json_atomic(path, &root)?;
    }
    Ok(())
}

/// Table-driven typed JSON store descriptor anchored under `~/.gemini/antigravity-cli/`.
pub struct JsonStoreFile<R, W: ?Sized = R> {
    pub filename: &'static str,
    read_fn: fn(&Path) -> R,
    write_fn: fn(&Path, &W) -> io::Result<()>,
}

impl<R, W: ?Sized> JsonStoreFile<R, W> {
    pub const fn new(
        filename: &'static str,
        read_fn: fn(&Path) -> R,
        write_fn: fn(&Path, &W) -> io::Result<()>,
    ) -> Self {
        Self {
            filename,
            read_fn,
            write_fn,
        }
    }
    pub fn path(&self) -> Option<PathBuf> {
        antigravity_cli_dir().map(|d| d.join(self.filename))
    }
    pub fn path_in_dir(&self, base_dir: &Path) -> PathBuf {
        base_dir.join(self.filename)
    }
    pub fn read_from_path(&self, path: &Path) -> R {
        (self.read_fn)(path)
    }
    pub fn write_to_path(&self, path: &Path, value: &W) -> io::Result<()> {
        (self.write_fn)(path, value)
    }
    pub fn save(&self, value: &W) -> io::Result<()> {
        let p = self
            .path()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位 HOME 目录"))?;
        self.write_to_path(&p, value)
    }
}

impl<R: Default, W: ?Sized> JsonStoreFile<R, W> {
    pub fn load(&self) -> R {
        self.path()
            .map(|p| self.read_from_path(&p))
            .unwrap_or_default()
    }
}

pub fn ui_settings_payload_json(settings: &UiSettings) -> Value {
    let n = settings.clone().normalized();
    let th = n.theme_preset.theme();
    json!({
        "theme_id": n.theme_preset.id(), "bg_hex": th.bg_hex(), "fg_hex": th.fg_hex(),
        "is_light": th.is_light, "font_family": n.font_family,
        "font_size": n.font_size, "show_help_tips": n.show_help_tips,
    })
}
fn read_str_set(p: &Path) -> HashSet<String> {
    load_json_or_default::<Vec<String>>(p).into_iter().collect()
}
fn write_str_set(p: &Path, items: &HashSet<String>) -> io::Result<()> {
    save_json_atomic(p, &items.iter().collect::<BTreeSet<_>>())
}
fn read_archive(p: &Path) -> ArchiveStore {
    let Ok(raw) = fs::read_to_string(p) else {
        return ArchiveStore::default();
    };
    if let Ok(mut s) = serde_json::from_str::<ArchiveStore>(&raw) {
        s.normalize();
        return s;
    }
    serde_json::from_str::<Vec<String>>(&raw)
        .map(|ids| ArchiveStore {
            archived_ids: ids.into_iter().collect(),
            ..Default::default()
        })
        .unwrap_or_default()
}
fn read_pinned(p: &Path) -> PinnedStore {
    let Ok(raw) = fs::read_to_string(p) else {
        return PinnedStore::default();
    };
    let clean = raw.trim_start_matches('\u{FEFF}');
    if let Ok(mut s) = serde_json::from_str::<PinnedStore>(clean) {
        s.normalize();
        return s;
    }
    serde_json::from_str::<Vec<String>>(clean)
        .map(|ids| {
            let mut s = PinnedStore {
                sessions: ids.into_iter().collect(),
                workspaces: BTreeSet::new(),
            };
            s.normalize();
            s
        })
        .unwrap_or_default()
}
fn read_ui_cfg(p: &Path) -> UiSettings {
    let mut cfg = UiSettings::default();
    let Some(v) = load_json_opt::<Value>(p) else {
        return cfg;
    };
    if let Some(id) = v.get("theme_id").and_then(Value::as_str) {
        cfg.theme_preset = crate::theme::ThemePreset::from_id(id);
    }
    if let Some(f) = json_str(&v, "font_family") {
        cfg.font_family = f.into();
    }
    if let Some(sz) = v.get("font_size").and_then(Value::as_u64) {
        cfg.font_size = (sz as u16).clamp(8, 20);
    }
    if let Some(tips) = v.get("show_help_tips").and_then(Value::as_bool) {
        cfg.show_help_tips = tips;
    }
    cfg.normalized()
}
fn read_outline(p: &Path) -> HashMap<String, HashMap<usize, String>> {
    let mut out = HashMap::new();
    for (sid, turns) in load_json_or_default::<HashMap<String, HashMap<String, String>>>(p) {
        let st = sid.trim();
        let mut m = HashMap::new();
        for (k, v) in turns {
            let c = v.split_whitespace().collect::<Vec<_>>().join(" ");
            if !c.is_empty()
                && let Ok(idx) = k.trim().parse()
            {
                m.insert(idx, c);
            }
        }
        if !st.is_empty() && !m.is_empty() {
            out.insert(st.into(), m);
        }
    }
    out
}
fn read_orch(p: &Path) -> OrchestratorConfig {
    let mut cfg = OrchestratorConfig::default();
    let Some(val) = load_json_opt::<Value>(p) else {
        return cfg;
    };
    if let Some(m) = json_str(&val, "model")
        && is_orchestrator_model(m)
        && let (_, Some(var)) = split_model_and_tier(m)
    {
        cfg.planner = format!("{} (High)", orchestrator_variant_to_planner_family(var));
    }
    if let Some(o) = val.get("orchestrator") {
        if let Some(s) = json_str(o, "planner") {
            cfg.planner = s.into();
        }
        if let Some(s) = json_str(o, "executor") {
            cfg.executor = s.into();
        }
    }
    cfg.planner = canonicalize_model_display(&cfg.planner);
    cfg.executor = canonicalize_model_display(&cfg.executor);
    cfg
}

macro_rules! json_stores {
    ($( $name:ident : ($r:ty $(, $w:ty)?) = ($file:expr, $rf:expr, $wf:expr); )*) => {
        $( pub const $name: JsonStoreFile<$r $(, $w)?> = JsonStoreFile::new($file, $rf, $wf); )*
    };
}

#[rustfmt::skip]
json_stores! {
    PINNED_SESSIONS_STORE: (PinnedStore) = ("ratatui_pinned_sessions.json", read_pinned, |p, s| { let mut n = s.clone(); n.normalize(); save_json_atomic(p, &n) });
    COLLAPSED_WORKSPACES_STORE: (HashSet<String>) = ("ratatui_collapsed_workspaces.json", read_str_set, write_str_set);
    ARCHIVE_STORE_FILE: (ArchiveStore) = ("ratatui_archived_sessions.json", read_archive, |p, s| { let mut n = s.clone(); n.normalize(); save_json_atomic(p, &n) });
    SESSION_MODELS_STORE: (HashMap<String, String>) = ("ratatui_session_models.json", load_json_or_default, |p, m| save_json_atomic(p, &m.iter().collect::<BTreeMap<_, _>>()));
    PRIVATE_MODE_STORE: ((HashSet<String>, HashSet<String>)) = ("ratatui_private_mode.json", |p| load_json_opt::<PrivateModeConfig>(p).map(|c| (c.session_ids.into_iter().collect(), c.workspaces.into_iter().collect())).unwrap_or_default(), |p, v| save_json_atomic(p, &PrivateModeConfig { session_ids: v.0.iter().cloned().collect(), workspaces: v.1.iter().cloned().collect() }));
    WINDOW_SIZE_STORE: (Option<WindowDimensions>, WindowDimensions) = ("ratatui_window_size.json", |p| load_json_opt::<WindowDimensions>(p).map(|d| WindowDimensions::clamped(d.columns, d.lines)), |p, d| save_json_atomic(p, &WindowDimensions::clamped(d.columns, d.lines)));
    LAST_SESSION_STORE: (Option<String>, str) = ("ratatui_last_session.json", |p| json_str(&load_json_opt::<Value>(p)?, "session_id").map(Into::into), |p, sid| if sid.trim().is_empty() { Ok(()) } else { save_json_atomic(p, &json!({ "session_id": sid.trim() })) });
    UI_SETTINGS_STORE: (UiSettings) = ("ui_settings.json", read_ui_cfg, |p, s| save_json_atomic(p, &ui_settings_payload_json(s)));
    TODOS_STORE: (Vec<TodoItem>, [TodoItem]) = ("ratatui_todos.json", load_json_or_default, save_json_atomic);
    CUSTOM_TITLES_STORE: (BTreeMap<String, String>) = ("ratatui_session_titles.json", |p| load_json_or_default::<BTreeMap<String, String>>(p).into_iter().filter_map(|(k, v)| { let (kt, vt) = (k.trim(), v.trim()); (!kt.is_empty() && !vt.is_empty()).then(|| (kt.into(), vt.into())) }).collect(), save_json_atomic);
    OUTLINE_LABELS_STORE: (HashMap<String, HashMap<usize, String>>) = ("ratatui_outline_labels.json", read_outline, |p, l| save_json_atomic(p, &l.iter().filter(|(_, m)| !m.is_empty()).map(|(s, t)| (s.as_str(), t.iter().map(|(&i, v)| (i, v.as_str())).collect::<BTreeMap<_, _>>())).collect::<BTreeMap<_, _>>()));
    FX_CACHE_STORE: (Option<FxRatesSnapshot>, FxRatesSnapshot) = ("ratatui_fx_cache.json", |p| { let s = load_json_opt::<FxRatesSnapshot>(p)?; [s.usd, s.jpy, s.aud, s.try_rate, s.ars].into_iter().all(|v| v.is_finite() && v > 0.0).then_some(s) }, save_json_atomic);
    ORCHESTRATOR_STORE: (OrchestratorConfig) = ("settings.json", read_orch, |p, c| update_settings_key(p, "orchestrator", json!({ "planner": c.planner, "executor": c.executor })));
    MODELS_CACHE_STORE: (Vec<DiscoveredAgyModel>) = ("ratatui_models_cache.json", load_json_or_default, save_json_atomic);
    QUOTA_CACHE_STORE: (Option<Value>, Value) = ("ratatui_quota_cache.json", load_json_opt, save_json_atomic);
    SESSION_SEGMENTS_STORE: (SessionSegmentsStore) = ("ratatui_session_segments.json", |p| { let mut s = load_json_or_default::<SessionSegmentsStore>(p); s.normalize(); s }, |p, s| { let mut n = s.clone(); n.normalize(); save_json_atomic(p, &n) });
}

pub fn load_default_model() -> String {
    let val = ORCHESTRATOR_STORE
        .path()
        .and_then(|p| load_json_opt::<Value>(&p));
    val.and_then(|v| json_str(&v, "model").map(canonicalize_model_display))
        .unwrap_or_else(|| "Gemini".into())
}
pub fn save_default_model(new_model: &str) -> io::Result<()> {
    let Some(p) = ORCHESTRATOR_STORE.path() else {
        return Ok(());
    };
    update_settings_key(&p, "model", Value::String(new_model.into()))
}

#[cfg(not(test))]
static DISCOVERED_MODELS_CACHE: OnceLock<Mutex<Vec<DiscoveredAgyModel>>> = OnceLock::new();
#[cfg(not(test))]
pub fn init_discovered_models_from_cache() {
    DISCOVERED_MODELS_CACHE.get_or_init(|| Mutex::new(MODELS_CACHE_STORE.load()));
}
#[cfg(not(test))]
pub(crate) fn current_discovered_models() -> Vec<DiscoveredAgyModel> {
    let cell = DISCOVERED_MODELS_CACHE.get_or_init(|| Mutex::new(MODELS_CACHE_STORE.load()));
    cell.lock().map(|g| g.clone()).unwrap_or_default()
}
#[cfg(test)]
pub(crate) fn current_discovered_models() -> Vec<DiscoveredAgyModel> {
    Vec::new()
}
#[cfg(not(test))]
pub fn store_discovered_models_cache(models: &[DiscoveredAgyModel]) {
    if !models.is_empty() {
        let cell = DISCOVERED_MODELS_CACHE.get_or_init(|| Mutex::new(Vec::new()));
        if let Ok(mut g) = cell.lock() {
            *g = models.to_vec();
        }
        let _ = MODELS_CACHE_STORE.save(&models.to_vec());
    }
}
#[cfg(test)]
pub fn store_discovered_models_cache(_: &[DiscoveredAgyModel]) {}

pub fn load_custom_session_titles_in_dir(base_dir: &Path) -> BTreeMap<String, String> {
    CUSTOM_TITLES_STORE.read_from_path(&CUSTOM_TITLES_STORE.path_in_dir(base_dir))
}
pub fn save_custom_session_titles_in_dir(
    dir: &Path,
    t: &BTreeMap<String, String>,
) -> io::Result<()> {
    CUSTOM_TITLES_STORE.write_to_path(&CUSTOM_TITLES_STORE.path_in_dir(dir), t)
}
pub fn read_todos_from_path(path: &Path, today: &str) -> (Vec<TodoItem>, bool) {
    let mut items = TODOS_STORE.read_from_path(path);
    let changed = prune_expired_todos(&mut items, today);
    (items, changed)
}
pub fn load_today_todos(today: &str) -> Vec<TodoItem> {
    let Some(path) = TODOS_STORE.path() else {
        return Vec::new();
    };
    let (items, expired) = read_todos_from_path(&path, today);
    if expired {
        let _ = TODOS_STORE.write_to_path(&path, &items);
    }
    items
}
