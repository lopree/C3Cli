use crate::domain::{
    CategorizedSkillEntry, InstalledSkillInfo, RightFileEntry, RightFileKind, SkillCategory,
    TranscriptStamp, percent_decode_str, validate_artifact_filename,
};
use crate::runtime::agy_pool::{COMPANION_AGENT_NAME, run_command_output_with_timeout};
use crate::runtime::transcript_tail::{
    TranscriptStep, clean_step_text_field, path_stamp, transcript_path_in_dir,
};
use crate::runtime::{antigravity_cli_dir, antigravity_config_dir};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeFileDialogOutcome {
    Selected(Vec<PathBuf>),
    Cancelled,
    Unavailable,
}

fn push_unique_file(
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<RightFileEntry>,
    kind: RightFileKind,
    label: String,
    full_path: PathBuf,
) {
    let canon = fs::canonicalize(&full_path).unwrap_or_else(|_| full_path.clone());
    if seen.insert(canon) {
        out.push(RightFileEntry {
            kind,
            label,
            full_path,
        });
    }
}

fn join_rel(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

pub fn format_uploaded_file_token(path: &Path, workspace_dir: &str) -> String {
    let display = (!workspace_dir.is_empty())
        .then(|| path.strip_prefix(Path::new(workspace_dir)).ok())
        .flatten()
        .filter(|r| !r.as_os_str().is_empty())
        .map(|r| r.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    if display.chars().any(char::is_whitespace) {
        format!("@\"{display}\"")
    } else {
        format!("@{display}")
    }
}

pub fn extract_extra_add_dirs_from_prompt(prompt: &str, workspace_dir: &str) -> Vec<PathBuf> {
    let chars: Vec<char> = prompt.chars().collect();
    let ws = Path::new(workspace_dir);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut extra = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '@' || (i > 0 && chars[i - 1].is_alphanumeric()) {
            i += 1;
            continue;
        }
        i += 1;
        if i >= chars.len() {
            break;
        }
        let raw_ref: String = if chars[i] == '"' {
            i += 1;
            let s = i;
            while i < chars.len() && chars[i] != '"' {
                i += 1;
            }
            let out = chars[s..i].iter().collect();
            if i < chars.len() && chars[i] == '"' {
                i += 1;
            }
            out
        } else {
            let s = i;
            while i < chars.len() && !chars[i].is_whitespace() {
                i += 1;
            }
            chars[s..i].iter().collect()
        };
        if raw_ref.is_empty() {
            continue;
        }
        let resolved = if let Some(rest) = raw_ref.strip_prefix("~/") {
            home.as_ref()
                .map(|h| h.join(rest))
                .unwrap_or_else(|| PathBuf::from(&raw_ref))
        } else {
            let p = Path::new(&raw_ref);
            if p.is_absolute() || workspace_dir.is_empty() {
                p.to_path_buf()
            } else {
                ws.join(p)
            }
        };
        if !resolved.exists() {
            continue;
        }
        let Some(dir) = (if resolved.is_dir() {
            Some(resolved)
        } else {
            resolved
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
        }) else {
            continue;
        };
        if (!workspace_dir.is_empty() && dir.starts_with(ws)) || extra.contains(&dir) {
            continue;
        }
        extra.push(dir);
    }
    extra
}

fn resolve_system_python3() -> &'static str {
    if Path::new("/usr/bin/python3").is_file() {
        "/usr/bin/python3"
    } else {
        "python3"
    }
}

pub fn pick_local_files_via_os_dialog(start_dir: &Path) -> NativeFileDialogOutcome {
    let dir_buf = if start_dir.is_dir() {
        start_dir.to_path_buf()
    } else {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from("."))
    };
    let dir_str = dir_buf.to_string_lossy().into_owned();
    let zenity_dir = format!("{}/", dir_str.trim_end_matches('/'));
    let py_bin = resolve_system_python3();
    const GTK_PY: &str = "import sys, gi\ngi.require_version('Gtk','3.0')\nfrom gi.repository import Gtk\nd=Gtk.FileChooserNative.new('选择要上传的本地文件',None,Gtk.FileChooserAction.OPEN,'上传','取消')\nd.set_select_multiple(True)\nif len(sys.argv)>1 and sys.argv[1]: d.set_current_folder(sys.argv[1])\nif d.run()==Gtk.ResponseType.ACCEPT:\n for f in d.get_filenames(): print(f)\n sys.exit(0)\nsys.exit(1)\n";

    #[rustfmt::skip]
    let cmds: [(&str, &[&str]); 3] = [
        ("kdialog", &["--title", "选择要上传的本地文件", "--multiple", "--separate-output", "--getopenfilename", &dir_str]),
        ("zenity", &["--file-selection", "--multiple", "--separator=\n", "--title=选择要上传的本地文件", "--filename", &zenity_dir]),
        (py_bin, &["-c", GTK_PY, &dir_str]),
    ];
    for (bin, args) in cmds {
        if let Ok(out) = Command::new(bin)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        {
            if !out.status.success() {
                return NativeFileDialogOutcome::Cancelled;
            }
            let paths: Vec<PathBuf> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect();
            return if paths.is_empty() {
                NativeFileDialogOutcome::Cancelled
            } else {
                NativeFileDialogOutcome::Selected(paths)
            };
        }
    }
    NativeFileDialogOutcome::Unavailable
}

pub(crate) const WORKSPACE_DIR_QT_PY: &str = r#"import json, os, sys, xml.etree.ElementTree as ET
try:
    from PyQt6.QtCore import QDir, QSortFilterProxyModel, QStorageInfo, QUrl
    from PyQt6.QtWidgets import QApplication, QFileDialog, QMessageBox
except ImportError:
    sys.exit(42)

start = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 and sys.argv[1] else os.path.expanduser("~")
if not os.path.isdir(start):
    start = os.path.expanduser("~")
raw_ex = json.loads(os.environ.get("RATATUI_EXCLUDED_WORKSPACES_JSON", "[]"))
excluded = set()
for p in raw_ex:
    if p:
        excluded.add(os.path.abspath(p))
        excluded.add(os.path.realpath(p))

SYS_PREFIXES = ("/boot/", "/var/", "/snap/", "/sys/", "/proc/", "/dev/", "/run/credentials/")
SYS_EXACT = {"/boot", "/boot/efi", "/efi", "/home", "/root", "/srv", "/var", "/usr", "/opt"}

def collect_sidebar_urls_and_roots(start_dir):
    urls = [QUrl("file:")]
    roots = ["/"]
    seen = {"", "/"}
    def add_path(p):
        if not p or not os.path.isdir(p):
            return
        ab, rp = os.path.abspath(p), os.path.realpath(p)
        if ab not in seen and rp not in seen:
            seen.add(ab)
            seen.add(rp)
            urls.append(QUrl.fromLocalFile(ab))
            roots.extend((ab, rp))

    add_path(os.path.expanduser("~"))
    for vol in QStorageInfo.mountedVolumes():
        if not (vol.isValid() and vol.isReady()):
            continue
        dev = bytes(vol.device()).decode("utf-8", "ignore")
        rp = vol.rootPath()
        if not rp:
            continue
        if not (dev.startswith("/dev/") or rp.startswith(("/mnt/", "/media/", "/run/media/"))):
            continue
        if rp != "/" and (rp in SYS_EXACT or rp.startswith(SYS_PREFIXES)):
            continue
        add_path(rp)
    user = os.environ.get("USER", "")
    for base in ("/mnt", "/media", f"/run/media/{user}" if user else ""):
        if base and os.path.isdir(base):
            try:
                for entry in sorted(os.listdir(base)):
                    full = os.path.join(base, entry)
                    if os.path.ismount(full):
                        add_path(full)
            except OSError:
                pass
    add_path(start_dir)
    xbel = os.path.expanduser("~/.local/share/user-places.xbel")
    if os.path.isfile(xbel):
        try:
            for bm in ET.parse(xbel).getroot().iter("bookmark"):
                href = bm.attrib.get("href", "")
                if href.startswith("file://"):
                    add_path(QUrl(href).toLocalFile())
        except Exception:
            pass
    gtk_bm = os.path.expanduser("~/.config/gtk-3.0/bookmarks")
    if os.path.isfile(gtk_bm):
        try:
            with open(gtk_bm, encoding="utf-8", errors="ignore") as fh:
                for line in fh:
                    href = line.strip().split(" ", 1)[0]
                    if href.startswith("file://"):
                        add_path(QUrl(href).toLocalFile())
        except OSError:
            pass
    return urls, roots

class WorkspaceDirProxy(QSortFilterProxyModel):
    def __init__(self, ex, seeds):
        super().__init__()
        self.ex = ex
        self.keep = {"/"}
        for seed in seeds:
            cur = seed
            while cur and cur != "/":
                self.keep.add(cur)
                cur = os.path.dirname(cur)

    def filterAcceptsRow(self, row, parent):
        sm = self.sourceModel()
        idx = sm.index(row, 0, parent)
        path = sm.filePath(idx) if hasattr(sm, "filePath") else ""
        if path:
            rp, ab = os.path.realpath(path), os.path.abspath(path)
            if (rp in self.ex or ab in self.ex) and rp not in self.keep and ab not in self.keep:
                return False
        return super().filterAcceptsRow(row, parent)

class FilteredDirDialog(QFileDialog):
    def __init__(self, ex, init_dir):
        super().__init__()
        self.ex = ex
        self.setWindowTitle("选择要添加的工作区文件夹")
        self.setOption(QFileDialog.Option.DontUseNativeDialog, True)
        self.setFileMode(QFileDialog.FileMode.Directory)
        self.setOption(QFileDialog.Option.ShowDirsOnly, True)
        self.setFilter(QDir.Filter.Dirs | QDir.Filter.NoDotAndDotDot | QDir.Filter.Drives)
        self.setLabelText(QFileDialog.DialogLabel.Accept, "选择文件夹")
        self.setLabelText(QFileDialog.DialogLabel.Reject, "取消")
        self.resize(780, 520)
        urls, roots = collect_sidebar_urls_and_roots(init_dir)
        self._proxy = WorkspaceDirProxy(ex, roots)
        self.setProxyModel(self._proxy)
        self.setSidebarUrls(urls)
        self.setDirectory(init_dir)

    def accept(self):
        files = self.selectedFiles()
        if files:
            sel = files[0]
            if os.path.realpath(sel) in self.ex or os.path.abspath(sel) in self.ex:
                QMessageBox.warning(self, "文件夹已存在", "该文件夹已在工作区或归档列表中，请选择尚未添加的文件夹。")
                return
        super().accept()

app = QApplication(sys.argv[:1])
dlg = FilteredDirDialog(excluded, start)
if dlg.exec() == QFileDialog.DialogCode.Accepted:
    sel = [f for f in dlg.selectedFiles() if f]
    if sel:
        print(sel[0])
        sys.exit(0)
sys.exit(1)
"#;

pub fn pick_workspace_dir_via_os_dialog(
    start_dir: &Path,
    excluded_dirs: &[PathBuf],
) -> NativeFileDialogOutcome {
    let dir_buf = if start_dir.is_dir() {
        start_dir.to_path_buf()
    } else {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from("."))
    };
    let dir_str = dir_buf.to_string_lossy().into_owned();
    let zenity_dir = format!("{}/", dir_str.trim_end_matches('/'));
    let py_bin = resolve_system_python3();
    let ex_strs: Vec<String> = excluded_dirs
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let excluded_json = serde_json::to_string(&ex_strs).unwrap_or_else(|_| "[]".into());

    if let Ok(out) = Command::new(py_bin)
        .args(["-c", WORKSPACE_DIR_QT_PY, &dir_str])
        .env("RATATUI_EXCLUDED_WORKSPACES_JSON", &excluded_json)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        if out.status.success() {
            let paths: Vec<PathBuf> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(1)
                .map(PathBuf::from)
                .collect();
            return if paths.is_empty() {
                NativeFileDialogOutcome::Cancelled
            } else {
                NativeFileDialogOutcome::Selected(paths)
            };
        }
        if out.status.code() != Some(42) {
            return NativeFileDialogOutcome::Cancelled;
        }
    }

    const GTK_DIR_PY: &str = "import sys, gi\ngi.require_version('Gtk','3.0')\nfrom gi.repository import Gtk\nd=Gtk.FileChooserNative.new('选择要添加的工作区文件夹',None,Gtk.FileChooserAction.SELECT_FOLDER,'选择','取消')\nif len(sys.argv)>1 and sys.argv[1]: d.set_current_folder(sys.argv[1])\nif d.run()==Gtk.ResponseType.ACCEPT:\n f=d.get_filename()\n if f: print(f)\n sys.exit(0)\nsys.exit(1)\n";
    #[rustfmt::skip]
    let cmds: [(&str, &[&str]); 3] = [
        ("kdialog", &["--title", "选择要添加的工作区文件夹", "--getexistingdirectory", &dir_str]),
        ("zenity", &["--file-selection", "--directory", "--title=选择要添加的工作区文件夹", "--filename", &zenity_dir]),
        (py_bin, &["-c", GTK_DIR_PY, &dir_str]),
    ];
    for (bin, args) in cmds {
        if let Ok(out) = Command::new(bin)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        {
            if !out.status.success() {
                return NativeFileDialogOutcome::Cancelled;
            }
            let paths: Vec<PathBuf> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(1)
                .map(PathBuf::from)
                .collect();
            return if paths.is_empty() {
                NativeFileDialogOutcome::Cancelled
            } else {
                NativeFileDialogOutcome::Selected(paths)
            };
        }
    }
    NativeFileDialogOutcome::Unavailable
}

pub fn collect_workspace_git_diff_summary(workspace: &str) -> String {
    let ws = Path::new(workspace);
    if !ws.is_dir() {
        return format!("工作区目录不存在：`{workspace}`");
    }
    let run_git = |args: &[&str]| {
        let mut c = Command::new("git");
        c.arg("-C").arg(ws).args(args);
        run_command_output_with_timeout(&mut c, Duration::from_secs(3))
    };
    let Ok(st_out) = run_git(&["status", "--short"]) else {
        return "无法执行 `git` 命令查看当前工作区改动。".to_string();
    };
    if !st_out.status.success() {
        return format!("当前工作区 `{workspace}` 不是 Git 仓库。");
    }
    let status_txt = String::from_utf8_lossy(&st_out.stdout).trim().to_string();
    let stat_txt = run_git(&["diff", "--stat"])
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    if status_txt.is_empty() && stat_txt.is_empty() {
        return format!("当前工作区 `{workspace}` 干净，暂无未提交改动。");
    }
    let mut out = format!("**工作区 Git 改动概览**（`{workspace}`）：\n");
    if !status_txt.is_empty() {
        let preview: Vec<_> = status_txt.lines().take(20).collect();
        out.push_str(&format!("\n```text\n{}", preview.join("\n")));
        if status_txt.lines().count() > 20 {
            out.push_str("\n…（更多改动请查看右侧「改动与产物」）");
        }
        out.push_str("\n```\n");
    }
    if !stat_txt.is_empty() {
        let preview: Vec<_> = stat_txt.lines().take(15).collect();
        out.push_str(&format!("\n```text\n{}\n```", preview.join("\n")));
    }
    out
}

pub fn rename_artifact_on_disk(old_path: &Path, new_name: &str) -> Result<PathBuf, String> {
    let clean = validate_artifact_filename(new_name)?;
    let new_path = old_path
        .parent()
        .ok_or("无法解析产物所在目录")?
        .join(&clean);
    if new_path == old_path {
        return Ok(new_path);
    }
    if !old_path.exists() {
        return Err("原产物文件不存在".into());
    }
    if new_path.exists() {
        return Err("同名文件已存在，请换一个名称".into());
    }
    fs::rename(old_path, &new_path).map_err(|e| format!("重命名失败：{e}"))?;
    Ok(new_path)
}

pub fn sanitize_title_for_fs(title: &str) -> String {
    let out: String = title
        .trim()
        .chars()
        .map(|ch| {
            if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control()
            {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let trimmed = out.trim_matches(|c: char| c == ' ' || c == '.');
    if trimmed.is_empty() {
        "未命名会话".to_string()
    } else {
        trimmed.to_string()
    }
}

fn sorted_dir_paths(dir: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    entries
}

fn collect_artifacts_in_dir(
    root: &Path,
    rel_prefix: &str,
    depth: usize,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<RightFileEntry>,
    max_entries: usize,
) {
    if !root.is_dir() || depth > 2 || out.len() >= max_entries {
        return;
    }
    for path in sorted_dir_paths(root) {
        if out.len() >= max_entries {
            break;
        }
        let Some(name) = path.file_name().map(|n| n.to_string_lossy()) else {
            continue;
        };
        if name.starts_with('.') || name.ends_with(".metadata.json") || name.ends_with(".pb") {
            continue;
        }
        let label = join_rel(rel_prefix, &name);
        if path.is_dir() {
            collect_artifacts_in_dir(&path, &label, depth + 1, seen, out, max_entries);
        } else if path.is_file() {
            push_unique_file(seen, out, RightFileKind::Artifact, label, path);
        }
    }
}

pub fn parse_git_porcelain_output(
    workspace: &str,
    porcelain_out: &str,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<RightFileEntry>,
    max_entries: usize,
) {
    let ws_root = Path::new(workspace);
    for line in porcelain_out.lines() {
        if out.len() >= max_entries {
            break;
        }
        if line.len() < 4 || !line.is_char_boundary(2) || !line.is_char_boundary(3) {
            continue;
        }
        let xy = &line[..2];
        let rel = line[3..]
            .trim()
            .rsplit_once(" -> ")
            .map(|(_, n)| n.trim())
            .unwrap_or_else(|| line[3..].trim())
            .trim_matches('"');
        if rel.is_empty() {
            continue;
        }
        let kind = if xy == "??" {
            RightFileKind::GitUntracked
        } else if xy.contains('A') {
            RightFileKind::GitAdded
        } else {
            RightFileKind::GitModified
        };
        push_unique_file(seen, out, kind, rel.to_string(), ws_root.join(rel));
    }
}

type TranscriptFilesCacheKey = (PathBuf, String, String, bool);
type TranscriptFilesCacheEntry = (TranscriptStamp, Vec<(PathBuf, RightFileKind)>);
static TRANSCRIPT_FILES_CACHE: OnceLock<
    Mutex<HashMap<TranscriptFilesCacheKey, TranscriptFilesCacheEntry>>,
> = OnceLock::new();

fn is_ignored_workspace_dir_name(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "__pycache__" | "node_modules" | "target" | "dist" | "build" | "venv" | "Assets"
        )
}

fn is_ignored_workspace_file_name(name: &str, is_workspace_root: bool) -> bool {
    name.starts_with('.')
        || name.ends_with('~')
        || [".tmp", ".swp", ".pyc", ".metadata.json", ".pb"]
            .iter()
            .any(|s| name.ends_with(s))
        || (is_workspace_root && matches!(name, "GEMINI.md" | "AGENTS.md" | "CLAUDE.md"))
}

fn format_right_file_label(path: &Path, workspace: &str) -> String {
    for prefix in [
        Path::new(workspace),
        Path::new("/mnt/mydata/Antigravity/Assets"),
    ] {
        if let Ok(rel) = path.strip_prefix(prefix)
            && !rel.as_os_str().is_empty()
        {
            return rel.to_string_lossy().into_owned();
        }
    }
    let comps: Vec<String> = path
        .iter()
        .filter_map(|c| {
            let s = c.to_string_lossy();
            (s != "/").then(|| s.into_owned())
        })
        .collect();
    if comps.is_empty() {
        path.to_string_lossy().into_owned()
    } else {
        comps[comps.len().saturating_sub(3)..].join("/")
    }
}

fn extract_write_or_edit_tool_path(tc: &Value) -> Option<(PathBuf, bool)> {
    let is_edit = match tc.get("name").or_else(|| tc.get("tool_name"))?.as_str()? {
        "write_file" | "default_api:write_file" => false,
        "edit_file" | "default_api:edit_file" => true,
        _ => return None,
    };
    let owned;
    let obj = match tc.get("args").or_else(|| tc.get("arguments"))? {
        Value::String(raw) => {
            owned = serde_json::from_str::<Value>(raw).ok()?;
            &owned
        }
        other => other,
    };
    let raw = obj
        .get("Path")
        .or_else(|| obj.get("path"))?
        .as_str()?
        .trim();
    if raw.is_empty() {
        return None;
    }
    let clean = if raw.starts_with('"') {
        serde_json::from_str::<String>(raw).unwrap_or_else(|_| raw.trim_matches('"').to_string())
    } else {
        raw.to_string()
    };
    (!clean.is_empty()).then(|| (PathBuf::from(clean), is_edit))
}

fn extract_file_uris_from_markdown(content: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut rest = content;
    while let Some(pos) = rest.find("file:///") {
        let after = &rest[pos + 7..];
        let end = after
            .find(['#', ')', ' ', '\t', '\r', '\n', '"', '\'', '<', '>', ']'])
            .unwrap_or(after.len());
        if end > 1 {
            out.push(PathBuf::from(percent_decode_str(&after[..end])));
        }
        rest = &after[end..];
    }
    out
}

fn collect_transcript_session_files(
    cli_dir: &Path,
    session_id: &str,
    workspace: &str,
    is_git_ws: bool,
) -> Vec<(PathBuf, RightFileKind)> {
    let tpath = transcript_path_in_dir(cli_dir, session_id);
    let Some(stamp) = path_stamp(&tpath) else {
        return Vec::new();
    };
    let key = (
        cli_dir.to_path_buf(),
        session_id.to_string(),
        workspace.to_string(),
        is_git_ws,
    );
    let cache = TRANSCRIPT_FILES_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(g) = cache.lock()
        && let Some((st, entries)) = g.get(&key)
        && *st == stamp
    {
        return entries.clone();
    }
    let Ok(file) = File::open(&tpath) else {
        return Vec::new();
    };
    let ws = Path::new(workspace);
    let (assets_root, kden_root, tmp_root) = (
        Path::new("/mnt/mydata/Antigravity/Assets"),
        Path::new("/mnt/mydata/KdenliveFile"),
        Path::new("/tmp"),
    );
    let excluded = |p: &Path| {
        p.starts_with(cli_dir)
            || (p.starts_with(tmp_root) && !p.starts_with(ws))
            || p.file_name()
                .and_then(|n| n.to_str())
                .is_none_or(|f| is_ignored_workspace_file_name(f, p.parent() == Some(ws)))
    };

    let mut entries = Vec::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(step) = serde_json::from_str::<TranscriptStep>(&line) else {
            continue;
        };
        for tc in &step.tool_calls {
            let Some((path, is_edit)) = extract_write_or_edit_tool_path(tc) else {
                continue;
            };
            if excluded(&path) {
                continue;
            }
            let kind = if (path.starts_with(ws) && !is_git_ws)
                || path.starts_with(assets_root)
                || path.starts_with(kden_root)
            {
                RightFileKind::Artifact
            } else if is_edit {
                RightFileKind::GitModified
            } else {
                RightFileKind::Artifact
            };
            entries.push((path, kind));
        }
        if step.step_type == "PLANNER_RESPONSE" {
            for path in extract_file_uris_from_markdown(&step.content) {
                if (path.starts_with(ws)
                    || path.starts_with(assets_root)
                    || path.starts_with(kden_root))
                    && !excluded(&path)
                {
                    entries.push((path, RightFileKind::Artifact));
                }
            }
        }
    }
    entries.reverse();
    if let Ok(mut g) = cache.lock() {
        g.insert(key, (stamp, entries.clone()));
    }
    entries
}

fn collect_non_git_workspace_files(
    workspace_root: &Path,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<RightFileEntry>,
    max_entries: usize,
) {
    if !workspace_root.is_dir() || out.len() >= max_entries {
        return;
    }
    let mut collected = Vec::new();
    let mut visited = 0usize;
    let mut queue = VecDeque::from([(workspace_root.to_path_buf(), String::new(), 0usize)]);
    while let Some((dir, prefix, depth)) = queue.pop_front() {
        if depth > 4 || visited >= 1000 {
            break;
        }
        for path in sorted_dir_paths(&dir) {
            visited += 1;
            if visited > 1000 {
                break;
            }
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if path.is_dir() {
                if !is_ignored_workspace_dir_name(&name) && depth < 4 {
                    queue.push_back((path, join_rel(&prefix, &name), depth + 1));
                }
            } else if path.is_file() && !is_ignored_workspace_file_name(&name, depth == 0) {
                let mtime = fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .unwrap_or(UNIX_EPOCH);
                collected.push((mtime, join_rel(&prefix, &name), path));
            }
        }
    }
    collected.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (_, label, full_path) in collected {
        if out.len() >= max_entries {
            break;
        }
        push_unique_file(seen, out, RightFileKind::Artifact, label, full_path);
    }
}

pub fn collect_right_panel_files(
    workspace: &str,
    session_id: &str,
    session_title: &str,
) -> Vec<RightFileEntry> {
    collect_right_panel_files_with_cli_dir(
        antigravity_cli_dir().as_deref(),
        workspace,
        session_id,
        session_title,
    )
}

pub fn collect_right_panel_files_with_cli_dir(
    cli_dir: Option<&Path>,
    workspace: &str,
    session_id: &str,
    session_title: &str,
) -> Vec<RightFileEntry> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let safe_title = sanitize_title_for_fs(session_title);
    let global_assets = PathBuf::from("/mnt/mydata/Antigravity/Assets").join(&safe_title);
    collect_artifacts_in_dir(&global_assets, "", 0, &mut seen, &mut out, 32);
    let ws_assets = Path::new(workspace).join("Assets").join(&safe_title);
    if ws_assets != global_assets {
        collect_artifacts_in_dir(&ws_assets, "", 0, &mut seen, &mut out, 48);
    }
    if let Some(dir) = cli_dir {
        collect_artifacts_in_dir(
            &dir.join("brain").join(session_id),
            "",
            0,
            &mut seen,
            &mut out,
            64,
        );
    }
    let git_output = Path::new(workspace)
        .is_dir()
        .then(|| {
            let mut cmd = Command::new("git");
            cmd.args([
                "-C",
                workspace,
                "-c",
                "core.quotepath=false",
                "status",
                "--porcelain",
                "-uall",
            ]);
            run_command_output_with_timeout(&mut cmd, Duration::from_secs(3))
                .ok()
                .filter(|o| o.status.success())
        })
        .flatten();
    if let Some(dir) = cli_dir {
        for (path, kind) in
            collect_transcript_session_files(dir, session_id, workspace, git_output.is_some())
        {
            if out.len() >= 96 {
                break;
            }
            if path.is_file() {
                push_unique_file(
                    &mut seen,
                    &mut out,
                    kind,
                    format_right_file_label(&path, workspace),
                    path,
                );
            }
        }
    }
    if let Some(output) = git_output {
        parse_git_porcelain_output(
            workspace,
            &String::from_utf8_lossy(&output.stdout),
            &mut seen,
            &mut out,
            96,
        );
    } else if Path::new(workspace).is_dir()
        && Path::new(workspace) != Path::new("/mnt/mydata/Antigravity")
    {
        collect_non_git_workspace_files(Path::new(workspace), &mut seen, &mut out, 96);
    }
    out
}

pub fn collect_workspace_files_for_picker(workspace: &str, limit: usize) -> Vec<String> {
    let root = Path::new(workspace);
    if !root.is_dir() || limit == 0 {
        return Vec::new();
    }
    let mut files = Vec::new();
    let mut queue = VecDeque::from([(root.to_path_buf(), 0usize)]);
    while let Some((dir, depth)) = queue.pop_front() {
        if files.len() >= limit || depth > 6 {
            continue;
        }
        for path in sorted_dir_paths(&dir) {
            if files.len() >= limit {
                break;
            }
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if is_ignored_workspace_dir_name(&name) || name == "out" {
                continue;
            }
            if path.is_dir() {
                if depth < 6 {
                    queue.push_back((path, depth + 1));
                }
            } else if path.is_file()
                && let Ok(rel) = path.strip_prefix(root)
            {
                files.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    files.sort();
    files
}

fn extract_html_comment_tag(content: &str, key: &str) -> Option<String> {
    let mut rest = content;
    while let Some(s) = rest.find("<!--") {
        let after = &rest[s + 4..];
        let end = after.find("-->")?;
        let comment = after[..end].trim();
        if let Some(plen) = comment
            .to_ascii_lowercase()
            .strip_prefix(key)
            .and_then(|x| x.trim_start().strip_prefix(':'))
            .map(|ac| comment.len() - ac.len())
        {
            let val = clean_step_text_field(&comment[plen..]);
            if !val.is_empty() {
                return Some(val);
            }
        }
        rest = &after[end + 3..];
    }
    None
}

fn parse_companion_identity_from_markdown(content: &str, fallback_stem: &str) -> (String, String) {
    let norm = content.replace("\r\n", "\n");
    let slug = norm
        .strip_prefix("---\n")
        .and_then(|a| a.find("\n---").map(|e| &a[..e]))
        .and_then(|fm| {
            fm.lines().find_map(|l| {
                l.trim()
                    .strip_prefix("name:")
                    .map(|r| strip_yaml_quotes(r).trim().to_string())
                    .filter(|s| !s.is_empty())
            })
        })
        .or_else(|| (!fallback_stem.trim().is_empty()).then(|| fallback_stem.trim().to_string()))
        .unwrap_or_else(|| COMPANION_AGENT_NAME.to_string());
    let display = extract_html_comment_tag(&norm, "nickname")
        .or_else(|| extract_html_comment_tag(&norm, "name"))
        .unwrap_or_else(|| {
            if slug != COMPANION_AGENT_NAME {
                slug.clone()
            } else {
                "子Agent实况".to_string()
            }
        });
    (slug, display)
}

pub(crate) fn resolve_companion_agent_identity_in_dir(agents_dir: &Path) -> (String, String) {
    let mut cands: Vec<PathBuf> = sorted_dir_paths(agents_dir)
        .into_iter()
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        })
        .collect();
    cands.sort();
    if let Some(path) = cands.first()
        && let Ok(content) = fs::read_to_string(path)
    {
        return parse_companion_identity_from_markdown(
            &content,
            path.file_stem().and_then(|s| s.to_str()).unwrap_or(""),
        );
    }
    (COMPANION_AGENT_NAME.to_string(), "子Agent实况".to_string())
}

pub fn resolve_companion_agent_identity() -> (String, String) {
    std::env::var_os("HOME")
        .map(|h| {
            resolve_companion_agent_identity_in_dir(
                &PathBuf::from(h).join(".gemini/config/plugins/ratatui-companion/agents"),
            )
        })
        .unwrap_or_else(|| (COMPANION_AGENT_NAME.to_string(), "子Agent实况".to_string()))
}

fn strip_yaml_quotes(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

fn parse_skill_frontmatter_raw(dir_name: &str, raw: &str) -> (String, String) {
    let mut lines = raw.trim_start_matches('\u{feff}').lines();
    let (mut name, mut desc) = (String::new(), String::new());
    if lines.next().is_some_and(|l| l.trim() == "---") {
        let mut collecting = false;
        let mut parts = Vec::new();
        for line in lines {
            let trimmed = line.trim();
            if trimmed == "---" {
                break;
            }
            if collecting {
                if line.starts_with(' ') || line.starts_with('\t') || trimmed.is_empty() {
                    if !trimmed.is_empty() {
                        parts.push(trimmed.to_string());
                    }
                    continue;
                }
                collecting = false;
            }
            if let Some((rk, rv)) = trimmed.split_once(':') {
                let val = rv.trim();
                match rk.trim().to_ascii_lowercase().as_str() {
                    "name" => {
                        let p = strip_yaml_quotes(val).trim();
                        if !p.is_empty() {
                            name = p.to_string();
                        }
                    }
                    "description" => {
                        if matches!(val, "" | ">" | ">-" | "|" | "|-") {
                            collecting = true;
                            parts.clear();
                        } else {
                            let p = strip_yaml_quotes(val).trim();
                            if !p.is_empty() {
                                parts = vec![p.to_string()];
                                collecting = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        desc = parts
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
    }
    if name.is_empty() {
        name = dir_name.to_string();
    }
    if desc.is_empty() {
        desc = format!("调用技能 `{name}`");
    }
    (name, desc)
}

pub fn parse_skill_frontmatter(dir_name: &str, raw: &str) -> InstalledSkillInfo {
    let (name, desc) = parse_skill_frontmatter_raw(dir_name, raw);
    InstalledSkillInfo {
        name,
        description: crate::markdown::truncate_display_width(&desc, 78),
    }
}

fn iter_skill_subdirs(root: &Path) -> Vec<(String, PathBuf, String)> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut subdirs: Vec<(String, PathBuf, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let dir_name = e.file_name().to_string_lossy().to_string();
            let md = path.join("SKILL.md");
            (path.is_dir() && !dir_name.starts_with('.') && md.is_file())
                .then_some((dir_name, path, md))
        })
        .collect();
    subdirs.sort_by_key(|a| a.0.to_ascii_lowercase());
    subdirs
        .into_iter()
        .filter_map(|(dir_name, dir_path, md)| {
            let mut buf = [0u8; 4096];
            let n = File::open(&md).ok()?.take(4096).read(&mut buf).ok()?;
            Some((
                dir_name,
                dir_path,
                String::from_utf8_lossy(&buf[..n]).into_owned(),
            ))
        })
        .collect()
}

pub fn discover_installed_skills_from_dirs(skill_roots: &[PathBuf]) -> Vec<InstalledSkillInfo> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for root in skill_roots {
        for (dir_name, _, raw) in iter_skill_subdirs(root) {
            let info = parse_skill_frontmatter(&dir_name, &raw);
            if seen.insert(info.name.to_ascii_lowercase()) {
                out.push(info);
            }
        }
    }
    out.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

#[cfg_attr(test, allow(dead_code))]
pub fn discover_installed_skills(workspace_dir: &str) -> Vec<InstalledSkillInfo> {
    let mut roots = Vec::new();
    let ws = workspace_dir.trim();
    if !ws.is_empty() && ws != "-" {
        let p = Path::new(ws);
        roots.extend([p.join(".agents/skills"), p.join(".agent/skills")]);
    }
    if let Some(h) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(h).join(".gemini/config/skills"));
    }
    discover_installed_skills_from_dirs(&roots)
}

const LOCAL_CUSTOM_SKILL_GROUP: &str = "本地自定义 / 独立技能";

pub fn extract_github_owner_repo(raw_url: &str) -> Option<String> {
    let cleaned = raw_url.trim().trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | '<' | '>' | '[' | ']' | '(' | ')' | ',' | ';' | '.'
        )
    });
    let after = cleaned
        .find("github.com/")
        .map(|i| &cleaned[i + 11..])
        .or_else(|| cleaned.find("github.com:").map(|i| &cleaned[i + 11..]))?;
    let mut parts = after.split(['/', '?', '#', ' ', '\t', '\r', '\n']);
    let owner = parts.next()?.trim();
    let raw_repo = parts.next()?.trim();
    let repo = raw_repo.strip_suffix(".git").unwrap_or(raw_repo);
    let ok = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    };
    (ok(owner) && ok(repo)).then(|| format!("{owner}/{repo}"))
}

fn load_skill_lock_sources(paths: &[PathBuf]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for path in paths {
        let Some(skills) = fs::read_to_string(path)
            .ok()
            .and_then(|r| serde_json::from_str::<Value>(&r).ok())
            .and_then(|v| v.get("skills").and_then(Value::as_object).cloned())
        else {
            continue;
        };
        for (name, entry) in skills {
            let repo = entry
                .get("sourceUrl")
                .and_then(Value::as_str)
                .and_then(extract_github_owner_repo)
                .or_else(|| {
                    entry.get("source").and_then(Value::as_str).and_then(|s| {
                        let t = s.trim();
                        if t.contains('/') && !t.contains("://") {
                            Some(t.strip_suffix(".git").unwrap_or(t).to_string())
                        } else {
                            extract_github_owner_repo(t)
                        }
                    })
                });
            if let Some(r) = repo {
                out.entry(name.trim().to_ascii_lowercase()).or_insert(r);
            }
        }
    }
    out
}

fn find_in_ancestors(
    skill_dir: &Path,
    mut probe: impl FnMut(&Path) -> Option<String>,
) -> Option<String> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let resolved = fs::canonicalize(skill_dir).unwrap_or_else(|_| skill_dir.to_path_buf());
    let mut cur = Some(resolved.as_path());
    for _ in 0..4 {
        let dir = cur?;
        if home.as_deref() == Some(dir) {
            break;
        }
        if let Some(found) = probe(dir) {
            return Some(found);
        }
        cur = dir.parent();
    }
    None
}

fn detect_third_party_repo_group(
    skill_dir: &Path,
    dir_name: &str,
    skill_name: &str,
    raw_skill_md: &str,
    lock_sources: &HashMap<String, String>,
) -> String {
    if let Some(repo) = find_in_ancestors(skill_dir, |dir| {
        let raw = fs::read_to_string(dir.join(".git/config")).ok()?;
        raw.lines().find_map(|l| {
            let (k, v) = l.trim().split_once('=')?;
            k.trim()
                .eq_ignore_ascii_case("url")
                .then(|| extract_github_owner_repo(v))
                .flatten()
        })
    }) {
        return repo;
    }
    let (dir_lc, name_lc) = (
        dir_name.to_ascii_lowercase(),
        skill_name.to_ascii_lowercase(),
    );
    if let Some(repo) = lock_sources
        .get(&dir_lc)
        .or_else(|| lock_sources.get(&name_lc))
    {
        return repo.clone();
    }
    if let Some(repo) = find_in_ancestors(skill_dir, |dir| {
        let val =
            serde_json::from_str::<Value>(&fs::read_to_string(dir.join("package.json")).ok()?)
                .ok()?;
        val.get("repository").and_then(|r| {
            r.as_str().and_then(extract_github_owner_repo).or_else(|| {
                r.get("url")
                    .and_then(Value::as_str)
                    .and_then(extract_github_owner_repo)
            })
        })
    }) {
        return repo;
    }

    let mut probes = vec![raw_skill_md.to_string()];
    if let Ok(f) = File::open(skill_dir.join("scripts/setup.sh")) {
        let mut buf = [0u8; 8192];
        if let Ok(n) = f.take(8192).read(&mut buf) {
            probes.push(String::from_utf8_lossy(&buf[..n]).into_owned());
        }
    }
    let core = dir_lc.split('-').next().unwrap_or(&dir_lc);
    for text in &probes {
        let mut s = text.as_str();
        while let Some(pos) = s.find("github.com/") {
            let cand = s[pos..]
                .split(|c: char| {
                    c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '>' | ',' | ';')
                })
                .next()
                .unwrap_or("");
            if let Some(or) = extract_github_owner_repo(cand) {
                let rp = or.split('/').nth(1).unwrap_or("").to_ascii_lowercase();
                if rp == dir_lc
                    || rp == name_lc
                    || (core.len() >= 4 && rp.contains(core))
                    || rp.starts_with(&dir_lc)
                    || dir_lc.starts_with(&rp)
                {
                    return or;
                }
            }
            s = &s[pos + 11..];
        }
    }
    for line in raw_skill_md.lines().take(30) {
        if let Some((k, v)) = line.trim().split_once(':')
            && k.trim().eq_ignore_ascii_case("author")
        {
            let a = strip_yaml_quotes(v).trim();
            if !a.is_empty() {
                return a.to_string();
            }
        }
    }
    if dir_lc.starts_with("remotion-")
        && (skill_dir.join("agents/openai.yaml").is_file() || raw_skill_md.contains("remotion.dev"))
    {
        return "remotion-dev/remotion".to_string();
    }
    if skill_dir.join("README.md").is_file()
        && skill_dir.join("references").is_dir()
        && raw_skill_md
            .lines()
            .take(15)
            .any(|l| l.trim() == "version: 0.1.0")
    {
        return "动效与视频技能集 (v0.1.0)".to_string();
    }
    LOCAL_CUSTOM_SKILL_GROUP.to_string()
}

fn extract_symlink_source_hint(link_path: &Path) -> Option<String> {
    let comps: Vec<String> = fs::read_link(link_path)
        .ok()?
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    let hint = if let Some(i) = comps.iter().rposition(|c| c == "node_modules") {
        let pkg = comps.get(i + 1)?;
        if pkg.starts_with('@')
            && let Some(sub) = comps.get(i + 2)
        {
            Some(format!("{pkg}/{sub}"))
        } else {
            Some(pkg.clone())
        }
    } else if let Some(i) = comps.iter().rposition(|c| c == "skills")
        && i > 0
        && let Some(p) = comps.get(i - 1)
        && !matches!(p.as_str(), "config" | "builtin" | ".gemini")
    {
        Some(p.clone())
    } else {
        None
    };
    hint.map(|h| crate::markdown::truncate_display_width(&h, 24))
}

pub fn workspace_skill_dirs(workspace_dir: &str) -> Vec<PathBuf> {
    let ws = workspace_dir.trim();
    if ws.is_empty() || ws == "-" {
        return Vec::new();
    }
    let p = Path::new(ws);
    vec![
        p.join(".agents/skills"),
        p.join(".agent/skills"),
        p.join(".gemini/skills"),
    ]
}

pub fn discover_categorized_skills_from_roots_with_locks(
    builtin_dir: Option<&Path>,
    third_party_dir: Option<&Path>,
    workspace_dirs: &[PathBuf],
    lock_paths: &[PathBuf],
) -> Vec<CategorizedSkillEntry> {
    let lock_sources = load_skill_lock_sources(lock_paths);
    let mut all = Vec::new();
    let specs: [(SkillCategory, Vec<&Path>); 3] = [
        (SkillCategory::Builtin, builtin_dir.into_iter().collect()),
        (
            SkillCategory::ThirdParty,
            third_party_dir.into_iter().collect(),
        ),
        (
            SkillCategory::Workspace,
            workspace_dirs.iter().map(PathBuf::as_path).collect(),
        ),
    ];
    for (cat, roots) in specs {
        let (mut seen, mut group) = (HashSet::new(), Vec::new());
        for (dir_name, skill_dir, raw) in roots.into_iter().flat_map(iter_skill_subdirs) {
            let (name, full_desc) = parse_skill_frontmatter_raw(&dir_name, &raw);
            if !seen.insert(name.to_ascii_lowercase()) {
                continue;
            }
            let is_symlink =
                fs::symlink_metadata(&skill_dir).is_ok_and(|m| m.file_type().is_symlink());
            let repo_group = if cat == SkillCategory::ThirdParty {
                detect_third_party_repo_group(&skill_dir, &dir_name, &name, &raw, &lock_sources)
            } else {
                cat.title().to_string()
            };
            group.push(CategorizedSkillEntry {
                name,
                description: crate::markdown::truncate_display_width(&full_desc, 180),
                category: cat,
                is_symlink,
                source_hint: is_symlink
                    .then(|| extract_symlink_source_hint(&skill_dir))
                    .flatten(),
                repo_group,
                skill_path: skill_dir,
            });
        }
        group.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.name.cmp(&b.name))
        });
        all.extend(group);
    }
    all
}

#[cfg(test)]
pub fn discover_categorized_skills_from_roots(
    builtin_dir: Option<&Path>,
    third_party_dir: Option<&Path>,
    workspace_dirs: &[PathBuf],
) -> Vec<CategorizedSkillEntry> {
    discover_categorized_skills_from_roots_with_locks(
        builtin_dir,
        third_party_dir,
        workspace_dirs,
        &[],
    )
}

#[cfg_attr(test, allow(dead_code))]
pub fn discover_categorized_skills(workspace_dir: &str) -> Vec<CategorizedSkillEntry> {
    let locks = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|h| {
            vec![
                h.join(".agents/.skill-lock.json"),
                h.join(".gemini/.skill-lock.json"),
            ]
        })
        .unwrap_or_default();
    discover_categorized_skills_from_roots_with_locks(
        antigravity_cli_dir()
            .map(|d| d.join("builtin/skills"))
            .as_deref(),
        antigravity_config_dir()
            .map(|d| d.join("skills"))
            .as_deref(),
        &workspace_skill_dirs(workspace_dir),
        &locks,
    )
}

/// Parses `[General]` `fixed=<Family>,...` from KDE `~/.config/kdeglobals`.
pub fn parse_kdeglobals_fixed_font(content: &str) -> Option<String> {
    let mut in_general = false;
    for line in content.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with(';') {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') {
            in_general = t.eq_ignore_ascii_case("[General]");
            continue;
        }
        if in_general
            && let Some((k, v)) = t.split_once('=')
            && k.trim().eq_ignore_ascii_case("fixed")
        {
            let fam = v
                .split(',')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches(|c| c == '\'' || c == '"');
            if !fam.is_empty() {
                return Some(fam.to_string());
            }
        }
    }
    None
}

/// Parses `gsettings get org.gnome.desktop.interface monospace-font-name` output
/// (e.g. `'Ubuntu Mono 11'` -> `"Ubuntu Mono"`).
pub fn parse_gsettings_monospace_font(raw: &str) -> Option<String> {
    let cleaned = raw.trim().trim_matches(|c| c == '\'' || c == '"').trim();
    if cleaned.is_empty() {
        return None;
    }
    let mut parts: Vec<&str> = cleaned.split_whitespace().collect();
    if parts.len() >= 2
        && let Some(last) = parts.last()
        && last.parse::<f32>().is_ok()
    {
        parts.pop();
    }
    let fam = parts.join(" ");
    (!fam.is_empty()).then_some(fam)
}

/// Checks whether `fc-list : family` stdout contains `target_family` (case-insensitive).
pub fn parse_fc_list_has_family(output: &str, target_family: &str) -> bool {
    let target = target_family.trim();
    if target.is_empty() {
        return false;
    }
    output.lines().any(|line| {
        line.split(',')
            .any(|token| token.trim().eq_ignore_ascii_case(target))
    })
}

#[cfg(not(test))]
fn run_font_probe_cmd(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    let out = run_command_output_with_timeout(&mut cmd, Duration::from_secs(2)).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(not(test))]
pub(crate) fn cached_system_font_env() -> &'static (String, bool) {
    static FONT_ENV: std::sync::OnceLock<(String, bool)> = std::sync::OnceLock::new();
    FONT_ENV.get_or_init(|| {
        let kde_font = std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(".config/kdeglobals"))
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|s| parse_kdeglobals_fixed_font(&s));
        let sys_mono = kde_font
            .or_else(|| {
                run_font_probe_cmd(
                    "gsettings",
                    &["get", "org.gnome.desktop.interface", "monospace-font-name"],
                )
                .and_then(|s| parse_gsettings_monospace_font(&s))
            })
            .or_else(|| {
                run_font_probe_cmd("fc-match", &["-f", "%{family[0]}\n", "monospace"]).and_then(
                    |s| {
                        s.lines()
                            .map(str::trim)
                            .find(|l| !l.is_empty())
                            .map(str::to_owned)
                    },
                )
            })
            .unwrap_or_else(|| "monospace".to_string());
        let has_lxgw = run_font_probe_cmd("fc-list", &[":", "family"])
            .is_some_and(|out| parse_fc_list_has_family(&out, crate::theme::LXGW_FONT_FAMILY));
        (sys_mono, has_lxgw)
    })
}
