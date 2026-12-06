use crate::domain::{
    CategorizedSkillEntry, InstalledSkillInfo, RightFileEntry, RightFileKind, SkillCategory,
    TranscriptStamp, percent_decode_str, validate_artifact_filename,
};
use crate::runtime::agy_pool::{COMPANION_AGENT_NAME, run_command_output_with_timeout};
use crate::runtime::antigravity_cli_dir;
use crate::runtime::antigravity_config_dir;
use crate::runtime::transcript_tail::{
    TranscriptStep, clean_step_text_field, transcript_path_in_dir,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeFileDialogOutcome {
    Selected(Vec<PathBuf>),
    Cancelled,
    Unavailable,
}

/// Formats an uploaded local file path as an `@` prompt reference token.
pub fn format_uploaded_file_token(path: &Path, workspace_dir: &str) -> String {
    let ws = Path::new(workspace_dir);
    let display = if !workspace_dir.is_empty()
        && let Ok(rel) = path.strip_prefix(ws)
        && !rel.as_os_str().is_empty()
    {
        rel.to_string_lossy().into_owned()
    } else {
        path.to_string_lossy().into_owned()
    };
    if display.chars().any(char::is_whitespace) {
        format!("@\"{display}\"")
    } else {
        format!("@{display}")
    }
}

/// Extracts parent directories of existing `@file` references outside `workspace_dir` for `agy --add-dir`.
pub fn extract_extra_add_dirs_from_prompt(prompt: &str, workspace_dir: &str) -> Vec<PathBuf> {
    let chars: Vec<char> = prompt.chars().collect();
    let ws_path = Path::new(workspace_dir);
    let home_dir = std::env::var_os("HOME").map(PathBuf::from);
    let mut extra_dirs: Vec<PathBuf> = Vec::new();
    let mut i = 0usize;

    while i < chars.len() {
        if chars[i] != '@' || (i > 0 && chars[i - 1].is_alphanumeric()) {
            i += 1;
            continue;
        }
        i += 1;
        if i >= chars.len() {
            break;
        }
        let raw_ref = if chars[i] == '"' {
            i += 1;
            let start = i;
            while i < chars.len() && chars[i] != '"' {
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            if i < chars.len() && chars[i] == '"' {
                i += 1;
            }
            s
        } else {
            let start = i;
            while i < chars.len() && !chars[i].is_whitespace() {
                i += 1;
            }
            chars[start..i].iter().collect()
        };

        if raw_ref.is_empty() {
            continue;
        }
        let resolved = if let Some(rest) = raw_ref.strip_prefix("~/") {
            match &home_dir {
                Some(h) => h.join(rest),
                None => PathBuf::from(&raw_ref),
            }
        } else {
            let p = Path::new(&raw_ref);
            if p.is_absolute() || workspace_dir.is_empty() {
                p.to_path_buf()
            } else {
                ws_path.join(p)
            }
        };

        if !resolved.exists() {
            continue;
        }
        let dir = if resolved.is_dir() {
            resolved
        } else {
            match resolved.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
                _ => continue,
            }
        };
        if (!workspace_dir.is_empty() && dir.starts_with(ws_path)) || extra_dirs.contains(&dir) {
            continue;
        }
        extra_dirs.push(dir);
    }

    extra_dirs
}

/// Opens the native desktop local file chooser (`kdialog` -> `zenity` -> GTK3 `FileChooserNative`).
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
    let parse_lines = |bytes: &[u8]| -> NativeFileDialogOutcome {
        let paths: Vec<PathBuf> = String::from_utf8_lossy(bytes)
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect();
        if paths.is_empty() {
            NativeFileDialogOutcome::Cancelled
        } else {
            NativeFileDialogOutcome::Selected(paths)
        }
    };

    if let Ok(out) = Command::new("kdialog")
        .args([
            "--title",
            "选择要上传的本地文件",
            "--multiple",
            "--separate-output",
            "--getopenfilename",
            &dir_str,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        return if out.status.success() {
            parse_lines(&out.stdout)
        } else {
            NativeFileDialogOutcome::Cancelled
        };
    }

    let zenity_dir = format!("{}/", dir_str.trim_end_matches('/'));
    if let Ok(out) = Command::new("zenity")
        .args([
            "--file-selection",
            "--multiple",
            "--separator=\n",
            "--title=选择要上传的本地文件",
            "--filename",
            &zenity_dir,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        return if out.status.success() {
            parse_lines(&out.stdout)
        } else {
            NativeFileDialogOutcome::Cancelled
        };
    }

    const GTK_PICKER_PY: &str = r#"import sys, gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk
dlg = Gtk.FileChooserNative.new(
    "选择要上传的本地文件", None, Gtk.FileChooserAction.OPEN, "上传", "取消"
)
dlg.set_select_multiple(True)
if len(sys.argv) > 1 and sys.argv[1]:
    dlg.set_current_folder(sys.argv[1])
if dlg.run() == Gtk.ResponseType.ACCEPT:
    for f in dlg.get_filenames():
        print(f)
    sys.exit(0)
sys.exit(1)
"#;
    if let Ok(out) = Command::new("python3")
        .args(["-c", GTK_PICKER_PY, &dir_str])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        return if out.status.success() {
            parse_lines(&out.stdout)
        } else {
            NativeFileDialogOutcome::Cancelled
        };
    }

    NativeFileDialogOutcome::Unavailable
}

/// Collects a compact `git status --short` & `git diff --stat` summary for `/diff`.
pub fn collect_workspace_git_diff_summary(workspace: &str) -> String {
    let ws = Path::new(workspace);
    if !ws.is_dir() {
        return format!("工作区目录不存在：`{workspace}`");
    }
    let mut status_cmd = Command::new("git");
    status_cmd.arg("-C").arg(ws).args(["status", "--short"]);
    let status_out = run_command_output_with_timeout(&mut status_cmd, Duration::from_secs(3));
    let Ok(status_out) = status_out else {
        return "无法执行 `git` 命令查看当前工作区改动。".to_string();
    };
    if !status_out.status.success() {
        return format!("当前工作区 `{workspace}` 不是 Git 仓库。");
    }
    let status_txt = String::from_utf8_lossy(&status_out.stdout)
        .trim()
        .to_string();
    let mut diff_cmd = Command::new("git");
    diff_cmd.arg("-C").arg(ws).args(["diff", "--stat"]);
    let stat_txt = run_command_output_with_timeout(&mut diff_cmd, Duration::from_secs(3))
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();

    if status_txt.is_empty() && stat_txt.is_empty() {
        return format!("当前工作区 `{workspace}` 干净，暂无未提交改动。");
    }
    let mut out = format!("**工作区 Git 改动概览**（`{workspace}`）：\n");
    if !status_txt.is_empty() {
        let preview: Vec<&str> = status_txt.lines().take(20).collect();
        out.push_str("\n```text\n");
        out.push_str(&preview.join("\n"));
        if status_txt.lines().count() > 20 {
            out.push_str("\n…（更多改动请查看右侧「改动与产物」）");
        }
        out.push_str("\n```\n");
    }
    if !stat_txt.is_empty() {
        let preview: Vec<&str> = stat_txt.lines().take(15).collect();
        out.push_str("\n```text\n");
        out.push_str(&preview.join("\n"));
        out.push_str("\n```");
    }
    out
}

pub fn rename_artifact_on_disk(old_path: &Path, new_name: &str) -> Result<PathBuf, String> {
    let clean_name = validate_artifact_filename(new_name)?;
    let parent = old_path
        .parent()
        .ok_or_else(|| "无法解析产物所在目录".to_string())?;
    let new_path = parent.join(&clean_name);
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

/// Sanitizes a session title so it is safe to use as a single directory component.
pub fn sanitize_title_for_fs(title: &str) -> String {
    let mut out = String::new();
    for ch in title.trim().chars() {
        if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim_matches(|c: char| c == ' ' || c == '.');
    if trimmed.is_empty() {
        "未命名会话".to_string()
    } else {
        trimmed.to_string()
    }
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
    let Ok(read_dir) = fs::read_dir(root) else {
        return;
    };
    let mut entries: Vec<PathBuf> = read_dir.flatten().map(|e| e.path()).collect();
    entries.sort();

    for path in entries {
        if out.len() >= max_entries {
            break;
        }
        let Some(name_os) = path.file_name() else {
            continue;
        };
        let name = name_os.to_string_lossy();
        if name.starts_with('.') || name.ends_with(".metadata.json") || name.ends_with(".pb") {
            continue;
        }
        let label = if rel_prefix.is_empty() {
            name.to_string()
        } else {
            format!("{rel_prefix}/{name}")
        };
        if path.is_dir() {
            collect_artifacts_in_dir(&path, &label, depth + 1, seen, out, max_entries);
        } else if path.is_file() {
            let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if seen.insert(canon) {
                out.push(RightFileEntry {
                    kind: RightFileKind::Artifact,
                    label,
                    full_path: path,
                });
            }
        }
    }
}

/// Parses `git status --porcelain` lines into `RightFileEntry` entries, deduplicated against `seen`.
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
        let mut rel = line[3..].trim();
        if let Some((_, new_part)) = rel.rsplit_once(" -> ") {
            rel = new_part.trim();
        }
        let rel = rel.trim_matches('"');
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
        let full_path = ws_root.join(rel);
        let canon = fs::canonicalize(&full_path).unwrap_or_else(|_| full_path.clone());
        if seen.insert(canon) {
            out.push(RightFileEntry {
                kind,
                label: rel.to_string(),
                full_path,
            });
        }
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
    if name.starts_with('.')
        || name.ends_with('~')
        || name.ends_with(".tmp")
        || name.ends_with(".swp")
        || name.ends_with(".pyc")
        || name.ends_with(".metadata.json")
        || name.ends_with(".pb")
    {
        return true;
    }
    is_workspace_root && matches!(name, "GEMINI.md" | "AGENTS.md" | "CLAUDE.md")
}

fn format_right_file_label(path: &Path, workspace: &str) -> String {
    if let Ok(rel) = path.strip_prefix(Path::new(workspace))
        && !rel.as_os_str().is_empty()
    {
        return rel.to_string_lossy().into_owned();
    }
    if let Ok(rel) = path.strip_prefix("/mnt/mydata/Antigravity/Assets")
        && !rel.as_os_str().is_empty()
    {
        return rel.to_string_lossy().into_owned();
    }
    let comps: Vec<String> = path
        .iter()
        .filter_map(|c| {
            let s = c.to_string_lossy();
            if s == "/" { None } else { Some(s.into_owned()) }
        })
        .collect();
    if comps.is_empty() {
        path.to_string_lossy().into_owned()
    } else {
        let start = comps.len().saturating_sub(3);
        comps[start..].join("/")
    }
}

fn extract_write_or_edit_tool_path(tc: &serde_json::Value) -> Option<(PathBuf, bool)> {
    let name = tc
        .get("name")
        .or_else(|| tc.get("tool_name"))
        .and_then(|v| v.as_str())?;
    let is_edit = match name {
        "write_file" | "default_api:write_file" => false,
        "edit_file" | "default_api:edit_file" => true,
        _ => return None,
    };
    let args_val = tc.get("args").or_else(|| tc.get("arguments"))?;
    let owned_parsed;
    let args_obj = match args_val {
        serde_json::Value::String(raw) => {
            owned_parsed = serde_json::from_str::<serde_json::Value>(raw).ok()?;
            &owned_parsed
        }
        other => other,
    };
    let raw_path = args_obj
        .get("Path")
        .or_else(|| args_obj.get("path"))
        .and_then(|v| v.as_str())?
        .trim();
    if raw_path.is_empty() {
        return None;
    }
    let clean = if raw_path.starts_with('"') {
        serde_json::from_str::<String>(raw_path)
            .unwrap_or_else(|_| raw_path.trim_matches('"').to_string())
    } else {
        raw_path.to_string()
    };
    if clean.is_empty() {
        None
    } else {
        Some((PathBuf::from(clean), is_edit))
    }
}

fn extract_file_uris_from_markdown(content: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut rest = content;
    while let Some(pos) = rest.find("file:///") {
        let after_scheme = &rest[pos + "file://".len()..];
        let end = after_scheme
            .find(['#', ')', ' ', '\t', '\r', '\n', '"', '\'', '<', '>', ']'])
            .unwrap_or(after_scheme.len());
        let raw_path = &after_scheme[..end];
        if raw_path.len() > 1 {
            out.push(PathBuf::from(percent_decode_str(raw_path)));
        }
        rest = &after_scheme[end..];
    }
    out
}

fn collect_transcript_session_files(
    cli_dir: &Path,
    session_id: &str,
    workspace: &str,
    is_git_ws: bool,
) -> Vec<(PathBuf, RightFileKind)> {
    let transcript_path = transcript_path_in_dir(cli_dir, session_id);
    let Ok(meta) = fs::metadata(&transcript_path) else {
        return Vec::new();
    };
    let Ok(modified) = meta.modified() else {
        return Vec::new();
    };
    let stamp: TranscriptStamp = (meta.len(), modified);
    let cache_key = (
        cli_dir.to_path_buf(),
        session_id.to_string(),
        workspace.to_string(),
        is_git_ws,
    );
    let cache = TRANSCRIPT_FILES_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some((cached_stamp, cached_entries)) = guard.get(&cache_key)
        && *cached_stamp == stamp
    {
        return cached_entries.clone();
    }

    let Ok(file) = File::open(&transcript_path) else {
        return Vec::new();
    };
    let ws_path = Path::new(workspace);
    let global_assets_root = Path::new("/mnt/mydata/Antigravity/Assets");
    let kdenlive_root = Path::new("/mnt/mydata/KdenliveFile");
    let tmp_root = Path::new("/tmp");
    let is_excluded_path = |p: &Path| -> bool {
        if p.starts_with(cli_dir) || (p.starts_with(tmp_root) && !p.starts_with(ws_path)) {
            return true;
        }
        let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
            return true;
        };
        let is_ws_root = p.parent() == Some(ws_path);
        is_ignored_workspace_file_name(fname, is_ws_root)
    };

    let mut entries: Vec<(PathBuf, RightFileKind)> = Vec::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(step) = serde_json::from_str::<TranscriptStep>(&line) else {
            continue;
        };
        for tc in &step.tool_calls {
            let Some((path, is_edit)) = extract_write_or_edit_tool_path(tc) else {
                continue;
            };
            if is_excluded_path(&path) {
                continue;
            }
            let kind = if (path.starts_with(ws_path) && !is_git_ws)
                || path.starts_with(global_assets_root)
                || path.starts_with(kdenlive_root)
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
                let in_deliverable_root = path.starts_with(ws_path)
                    || path.starts_with(global_assets_root)
                    || path.starts_with(kdenlive_root);
                if !in_deliverable_root || is_excluded_path(&path) {
                    continue;
                }
                entries.push((path, RightFileKind::Artifact));
            }
        }
    }

    // Put the most recently touched/linked deliverables first.
    entries.reverse();
    if let Ok(mut guard) = cache.lock() {
        guard.insert(cache_key, (stamp, entries.clone()));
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

    let mut collected: Vec<(SystemTime, String, PathBuf)> = Vec::new();
    let mut visited_entries = 0usize;
    let mut queue: VecDeque<(PathBuf, String, usize)> = VecDeque::new();
    queue.push_back((workspace_root.to_path_buf(), String::new(), 0));

    while let Some((dir, rel_prefix, depth)) = queue.pop_front() {
        if depth > 4 || visited_entries >= 1000 {
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        children.sort();
        for path in children {
            visited_entries += 1;
            if visited_entries > 1000 {
                break;
            }
            let Some(name_os) = path.file_name() else {
                continue;
            };
            let name = name_os.to_string_lossy();
            if path.is_dir() {
                if !is_ignored_workspace_dir_name(&name) && depth < 4 {
                    let sub_rel = if rel_prefix.is_empty() {
                        name.to_string()
                    } else {
                        format!("{rel_prefix}/{name}")
                    };
                    queue.push_back((path, sub_rel, depth + 1));
                }
            } else if path.is_file() {
                if is_ignored_workspace_file_name(&name, depth == 0) {
                    continue;
                }
                let rel_label = if rel_prefix.is_empty() {
                    name.to_string()
                } else {
                    format!("{rel_prefix}/{name}")
                };
                let mtime = fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .unwrap_or(UNIX_EPOCH);
                collected.push((mtime, rel_label, path));
            }
        }
    }

    collected.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (_, label, full_path) in collected {
        if out.len() >= max_entries {
            break;
        }
        let canon = fs::canonicalize(&full_path).unwrap_or_else(|_| full_path.clone());
        if seen.insert(canon) {
            out.push(RightFileEntry {
                kind: RightFileKind::Artifact,
                label,
                full_path,
            });
        }
    }
}

/// Collects session artifacts (`Assets/`, `brain/`, transcript deliverables) and workspace changes
/// (Git changes or non-Git workspace deliverables) for the right-bottom panel.
pub fn collect_right_panel_files(
    workspace: &str,
    session_id: &str,
    session_title: &str,
) -> Vec<RightFileEntry> {
    let cli_dir = antigravity_cli_dir();
    collect_right_panel_files_with_cli_dir(cli_dir.as_deref(), workspace, session_id, session_title)
}

pub fn collect_right_panel_files_with_cli_dir(
    cli_dir: Option<&Path>,
    workspace: &str,
    session_id: &str,
    session_title: &str,
) -> Vec<RightFileEntry> {
    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let safe_title = sanitize_title_for_fs(session_title);

    let global_assets = PathBuf::from("/mnt/mydata/Antigravity/Assets").join(&safe_title);
    collect_artifacts_in_dir(&global_assets, "", 0, &mut seen, &mut out, 32);

    let ws_assets = Path::new(workspace).join("Assets").join(&safe_title);
    if ws_assets != global_assets {
        collect_artifacts_in_dir(&ws_assets, "", 0, &mut seen, &mut out, 48);
    }

    if let Some(dir) = cli_dir {
        let brain_dir = dir.join("brain").join(session_id);
        collect_artifacts_in_dir(&brain_dir, "", 0, &mut seen, &mut out, 64);
    }

    let git_output = if Path::new(workspace).is_dir() {
        let mut git_cmd = Command::new("git");
        git_cmd.args([
            "-C",
            workspace,
            "-c",
            "core.quotepath=false",
            "status",
            "--porcelain",
            "-uall",
        ]);
        run_command_output_with_timeout(&mut git_cmd, Duration::from_secs(3))
            .ok()
            .filter(|o| o.status.success())
    } else {
        None
    };
    let is_git_ws = git_output.is_some();

    if let Some(dir) = cli_dir {
        for (path, kind) in collect_transcript_session_files(dir, session_id, workspace, is_git_ws)
        {
            if out.len() >= 96 {
                break;
            }
            if !path.is_file() {
                continue;
            }
            let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if seen.insert(canon) {
                out.push(RightFileEntry {
                    kind,
                    label: format_right_file_label(&path, workspace),
                    full_path: path,
                });
            }
        }
    }

    if let Some(output) = git_output {
        let stdout = String::from_utf8_lossy(&output.stdout);
        parse_git_porcelain_output(workspace, &stdout, &mut seen, &mut out, 96);
    } else {
        let ws_path = Path::new(workspace);
        if ws_path.is_dir() && ws_path != Path::new("/mnt/mydata/Antigravity") {
            collect_non_git_workspace_files(ws_path, &mut seen, &mut out, 96);
        }
    }

    out
}

/// Collects relative file paths inside `workspace` (BFS up to depth 6) for `@` file reference completion.
pub fn collect_workspace_files_for_picker(workspace: &str, limit: usize) -> Vec<String> {
    let root = Path::new(workspace);
    if !root.is_dir() || limit == 0 {
        return Vec::new();
    }

    let mut files = Vec::new();
    let mut queue = std::collections::VecDeque::new();
    queue.push_back((root.to_path_buf(), 0usize));

    while let Some((dir, depth)) = queue.pop_front() {
        if files.len() >= limit || depth > 6 {
            continue;
        }
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = read_dir.flatten().map(|e| e.path()).collect();
        children.sort();
        for path in children {
            if files.len() >= limit {
                break;
            }
            let Some(name_os) = path.file_name() else {
                continue;
            };
            let name = name_os.to_string_lossy();
            if name.starts_with('.')
                || matches!(
                    name.as_ref(),
                    "target" | "node_modules" | "dist" | "build" | "__pycache__" | "out" | "Assets"
                )
            {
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
    while let Some(start) = rest.find("<!--") {
        let after_start = &rest[start + 4..];
        let Some(end) = after_start.find("-->") else {
            break;
        };
        let comment = after_start[..end].trim();
        let lower = comment.to_ascii_lowercase();
        if let Some(prefix_len) = lower
            .strip_prefix(key)
            .and_then(|s| s.trim_start().strip_prefix(':'))
            .map(|after_colon| comment.len() - after_colon.len())
        {
            let val = clean_step_text_field(&comment[prefix_len..]);
            if !val.is_empty() {
                return Some(val);
            }
        }
        rest = &after_start[end + 3..];
    }
    None
}

fn parse_companion_identity_from_markdown(content: &str, fallback_stem: &str) -> (String, String) {
    let mut agent_slug: Option<String> = None;
    let normalized = content.replace("\r\n", "\n");
    if let Some(after_open) = normalized.strip_prefix("---\n")
        && let Some(end_fm) = after_open.find("\n---")
    {
        for line in after_open[..end_fm].lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("name:") {
                let name = strip_yaml_quotes(rest).trim();
                if !name.is_empty() {
                    agent_slug = Some(name.to_string());
                    break;
                }
            }
        }
    }

    let resolved_slug = agent_slug
        .or_else(|| (!fallback_stem.trim().is_empty()).then(|| fallback_stem.trim().to_string()))
        .unwrap_or_else(|| COMPANION_AGENT_NAME.to_string());

    let nickname = extract_html_comment_tag(&normalized, "nickname")
        .or_else(|| extract_html_comment_tag(&normalized, "name"));
    let display_name = match nickname {
        Some(n) => n,
        None if resolved_slug != COMPANION_AGENT_NAME => resolved_slug.clone(),
        None => "子Agent实况".to_string(),
    };

    (resolved_slug, display_name)
}

/// Scans `agents_dir/*.md` to resolve the companion subagent's `(cli_agent_slug, ui_display_name)`.
pub(crate) fn resolve_companion_agent_identity_in_dir(agents_dir: &Path) -> (String, String) {
    let mut candidates: Vec<PathBuf> = fs::read_dir(agents_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        })
        .collect();
    candidates.sort();

    if let Some(path) = candidates.first()
        && let Ok(content) = fs::read_to_string(path)
    {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        return parse_companion_identity_from_markdown(&content, stem);
    }

    (COMPANION_AGENT_NAME.to_string(), "子Agent实况".to_string())
}

/// Resolves `(cli_agent_slug, ui_display_name)` from `~/.gemini/config/plugins/ratatui-companion/agents/*.md`.
pub fn resolve_companion_agent_identity() -> (String, String) {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return (COMPANION_AGENT_NAME.to_string(), "子Agent实况".to_string());
    };
    let agents_dir = home.join(".gemini/config/plugins/ratatui-companion/agents");
    resolve_companion_agent_identity_in_dir(&agents_dir)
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

/// Parses optional `--- ... ---` YAML frontmatter at the top of a `SKILL.md` file without truncating description.
fn parse_skill_frontmatter_raw(dir_name: &str, raw: &str) -> (String, String) {
    let clean_raw = raw.trim_start_matches('\u{feff}');
    let mut lines = clean_raw.lines();
    let mut name = String::new();
    let mut description = String::new();

    if lines.next().is_some_and(|l| l.trim() == "---") {
        let mut collecting_desc = false;
        let mut desc_parts: Vec<String> = Vec::new();
        for line in lines {
            let trimmed = line.trim();
            if trimmed == "---" {
                break;
            }
            if collecting_desc {
                if line.starts_with(' ') || line.starts_with('\t') || trimmed.is_empty() {
                    if !trimmed.is_empty() {
                        desc_parts.push(trimmed.to_string());
                    }
                    continue;
                }
                collecting_desc = false;
            }

            if let Some((raw_key, raw_val)) = trimmed.split_once(':') {
                let key = raw_key.trim().to_ascii_lowercase();
                let val = raw_val.trim();
                match key.as_str() {
                    "name" => {
                        let parsed = strip_yaml_quotes(val).trim();
                        if !parsed.is_empty() {
                            name = parsed.to_string();
                        }
                    }
                    "description" => {
                        if matches!(val, "" | ">" | ">-" | "|" | "|-") {
                            collecting_desc = true;
                            desc_parts.clear();
                        } else {
                            let parsed = strip_yaml_quotes(val).trim();
                            if !parsed.is_empty() {
                                desc_parts = vec![parsed.to_string()];
                                collecting_desc = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        description = desc_parts
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
    }

    if name.is_empty() {
        name = dir_name.to_string();
    }
    if description.is_empty() {
        description = format!("调用技能 `{name}`");
    }

    (name, description)
}

/// Parses optional `--- ... ---` YAML frontmatter at the top of a `SKILL.md` file.
pub fn parse_skill_frontmatter(dir_name: &str, raw: &str) -> InstalledSkillInfo {
    let (name, mut description) = parse_skill_frontmatter_raw(dir_name, raw);
    description = crate::markdown::truncate_display_width(&description, 78);
    InstalledSkillInfo { name, description }
}

/// Discovers installed skills from ordered root directories (earlier roots override later ones).
pub fn discover_installed_skills_from_dirs(skill_roots: &[PathBuf]) -> Vec<InstalledSkillInfo> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<InstalledSkillInfo> = Vec::new();

    for root in skill_roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut subdirs: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if !path.is_dir() {
                    return None;
                }
                let dir_name = entry.file_name().to_string_lossy().to_string();
                if dir_name.starts_with('.') {
                    return None;
                }
                let skill_md = path.join("SKILL.md");
                skill_md.is_file().then_some((dir_name, skill_md))
            })
            .collect();
        subdirs.sort_by_key(|a| a.0.to_ascii_lowercase());

        for (dir_name, skill_md) in subdirs {
            let Ok(file) = File::open(&skill_md) else {
                continue;
            };
            let mut buf = [0u8; 4096];
            let Ok(n) = file.take(4096).read(&mut buf) else {
                continue;
            };
            let raw = String::from_utf8_lossy(&buf[..n]);
            let info = parse_skill_frontmatter(&dir_name, &raw);
            let key = info.name.to_ascii_lowercase();
            if seen.insert(key) {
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

/// Discovers workspace and global Antigravity skills (`<ws>/.agents/skills`, `<ws>/.agent/skills`, `~/.gemini/config/skills`).
#[cfg_attr(test, allow(dead_code))]
pub fn discover_installed_skills(workspace_dir: &str) -> Vec<InstalledSkillInfo> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let ws = workspace_dir.trim();
    if !ws.is_empty() && ws != "-" {
        let ws_path = Path::new(ws);
        roots.push(ws_path.join(".agents").join("skills"));
        roots.push(ws_path.join(".agent").join("skills"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join(".gemini/config/skills"));
    }
    discover_installed_skills_from_dirs(&roots)
}

const LOCAL_CUSTOM_SKILL_GROUP: &str = "本地自定义 / 独立技能";

/// Extracts `owner/repo` from GitHub HTTPS/SSH URLs or bare `github.com/owner/repo` refs.
pub fn extract_github_owner_repo(raw_url: &str) -> Option<String> {
    let cleaned = raw_url.trim().trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | '<' | '>' | '[' | ']' | '(' | ')' | ',' | ';' | '.'
        )
    });
    let after_host = if let Some(idx) = cleaned.find("github.com/") {
        &cleaned[idx + "github.com/".len()..]
    } else {
        let idx = cleaned.find("github.com:")?;
        &cleaned[idx + "github.com:".len()..]
    };

    let mut parts = after_host.split(['/', '?', '#', ' ', '\t', '\r', '\n']);
    let owner = parts.next()?.trim();
    let raw_repo = parts.next()?.trim();
    let repo = raw_repo.strip_suffix(".git").unwrap_or(raw_repo);

    let is_valid = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    };
    if is_valid(owner) && is_valid(repo) {
        Some(format!("{owner}/{repo}"))
    } else {
        None
    }
}

/// Reads skill lockfiles (e.g. `~/.agents/.skill-lock.json`) mapping lowercase skill names to `owner/repo`.
fn load_skill_lock_sources(paths: &[PathBuf]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for path in paths {
        let Ok(raw) = fs::read_to_string(path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        let Some(skills_obj) = val.get("skills").and_then(|v| v.as_object()) else {
            continue;
        };
        for (name, entry) in skills_obj {
            let repo = entry
                .get("sourceUrl")
                .and_then(|v| v.as_str())
                .and_then(extract_github_owner_repo)
                .or_else(|| {
                    entry.get("source").and_then(|v| v.as_str()).and_then(|s| {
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

fn find_git_remote_repo_in_ancestors(skill_dir: &Path) -> Option<String> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let resolved = fs::canonicalize(skill_dir).unwrap_or_else(|_| skill_dir.to_path_buf());
    let mut cur: Option<&Path> = Some(resolved.as_path());
    for _ in 0..4 {
        let dir = cur?;
        if let Some(h) = &home
            && dir == h.as_path()
        {
            break;
        }
        let git_cfg = dir.join(".git").join("config");
        if git_cfg.is_file()
            && let Ok(raw) = fs::read_to_string(&git_cfg)
        {
            for line in raw.lines() {
                let t = line.trim();
                if let Some((k, v)) = t.split_once('=')
                    && k.trim().eq_ignore_ascii_case("url")
                    && let Some(repo) = extract_github_owner_repo(v)
                {
                    return Some(repo);
                }
            }
        }
        cur = dir.parent();
    }
    None
}

fn find_package_json_repo_in_ancestors(skill_dir: &Path) -> Option<String> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let resolved = fs::canonicalize(skill_dir).unwrap_or_else(|_| skill_dir.to_path_buf());
    let mut cur: Option<&Path> = Some(resolved.as_path());
    for _ in 0..4 {
        let dir = cur?;
        if let Some(h) = &home
            && dir == h.as_path()
        {
            break;
        }
        let pkg_path = dir.join("package.json");
        if pkg_path.is_file()
            && let Ok(raw) = fs::read_to_string(&pkg_path)
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        {
            let repo_opt = val.get("repository").and_then(|r| {
                r.as_str().and_then(extract_github_owner_repo).or_else(|| {
                    r.get("url")
                        .and_then(|u| u.as_str())
                        .and_then(extract_github_owner_repo)
                })
            });
            if let Some(repo) = repo_opt {
                return Some(repo);
            }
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
    // 1. Real .git/config remote up to 3 parent levels (handles symlinked external clones too)
    if let Some(repo) = find_git_remote_repo_in_ancestors(skill_dir) {
        return repo;
    }

    // 2. Lockfile entry (~/.agents/.skill-lock.json / ~/.gemini/.skill-lock.json)
    if let Some(repo) = lock_sources
        .get(&dir_name.to_ascii_lowercase())
        .or_else(|| lock_sources.get(&skill_name.to_ascii_lowercase()))
    {
        return repo.clone();
    }

    // 3. Nearest package.json repository URL (e.g. ~/.local/share/hyperframes/node_modules/hyperframes)
    if let Some(repo) = find_package_json_repo_in_ancestors(skill_dir) {
        return repo;
    }

    // 4. GitHub URLs in SKILL.md / scripts/setup.sh + frontmatter author
    let mut probe_texts = vec![raw_skill_md.to_string()];
    let setup_sh = skill_dir.join("scripts").join("setup.sh");
    if setup_sh.is_file()
        && let Ok(f) = File::open(&setup_sh)
    {
        let mut buf = [0u8; 8192];
        if let Ok(n) = f.take(8192).read(&mut buf) {
            probe_texts.push(String::from_utf8_lossy(&buf[..n]).to_string());
        }
    }
    let dir_lc = dir_name.to_ascii_lowercase();
    let name_lc = skill_name.to_ascii_lowercase();
    let core_token = dir_lc.split('-').next().unwrap_or(&dir_lc);
    for text in &probe_texts {
        let mut search = text.as_str();
        while let Some(pos) = search.find("github.com/") {
            let candidate = search[pos..]
                .split(|c: char| {
                    c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '>' | ',' | ';')
                })
                .next()
                .unwrap_or("");
            if let Some(owner_repo) = extract_github_owner_repo(candidate) {
                let repo_part = owner_repo
                    .split('/')
                    .nth(1)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if repo_part == dir_lc
                    || repo_part == name_lc
                    || (core_token.len() >= 4 && repo_part.contains(core_token))
                    || repo_part.starts_with(&dir_lc)
                    || dir_lc.starts_with(&repo_part)
                {
                    return owner_repo;
                }
            }
            search = &search[pos + "github.com/".len()..];
        }
    }

    for line in raw_skill_md.lines().take(30) {
        let trimmed = line.trim();
        if let Some((k, v)) = trimmed.split_once(':')
            && k.trim().eq_ignore_ascii_case("author")
        {
            let author = strip_yaml_quotes(v).trim();
            if !author.is_empty() {
                return author.to_string();
            }
        }
    }

    // 5. Well-known suite fingerprints for vendor skill bundles installed without .git
    if dir_lc.starts_with("remotion-")
        && (skill_dir.join("agents").join("openai.yaml").is_file()
            || raw_skill_md.contains("remotion.dev"))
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

/// Derives a concise external repository/package name from a symlinked skill path.
fn extract_symlink_source_hint(link_path: &Path) -> Option<String> {
    let target = fs::read_link(link_path).ok()?;
    let comps: Vec<String> = target
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    if comps.is_empty() {
        return None;
    }

    let mut raw_hint: Option<String> = None;
    if let Some(nm_idx) = comps.iter().rposition(|c| c == "node_modules") {
        if let Some(pkg) = comps.get(nm_idx + 1) {
            if pkg.starts_with('@')
                && let Some(sub) = comps.get(nm_idx + 2)
            {
                raw_hint = Some(format!("{pkg}/{sub}"));
            } else {
                raw_hint = Some(pkg.clone());
            }
        }
    } else if let Some(skills_idx) = comps.iter().rposition(|c| c == "skills")
        && skills_idx > 0
        && let Some(parent) = comps.get(skills_idx - 1)
        && !matches!(parent.as_str(), "config" | "builtin" | ".gemini")
    {
        raw_hint = Some(parent.clone());
    }

    raw_hint.map(|h| crate::markdown::truncate_display_width(&h, 24))
}

/// Builds candidate skill directories inside a workspace (`<ws>/.agents/skills`, `<ws>/.agent/skills`, `<ws>/.gemini/skills`).
pub fn workspace_skill_dirs(workspace_dir: &str) -> Vec<PathBuf> {
    let ws = workspace_dir.trim();
    if ws.is_empty() || ws == "-" {
        return Vec::new();
    }
    let ws_path = Path::new(ws);
    vec![
        ws_path.join(".agents").join("skills"),
        ws_path.join(".agent").join("skills"),
        ws_path.join(".gemini").join("skills"),
    ]
}

fn scan_skills_root_into(
    root: &Path,
    category: SkillCategory,
    lock_sources: &HashMap<String, String>,
    seen: &mut HashSet<String>,
    out: &mut Vec<CategorizedSkillEntry>,
) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut subdirs: Vec<(String, PathBuf, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let dir_name = entry.file_name().to_string_lossy().to_string();
            if dir_name.starts_with('.') {
                return None;
            }
            let skill_md = path.join("SKILL.md");
            skill_md.is_file().then_some((dir_name, path, skill_md))
        })
        .collect();
    subdirs.sort_by_key(|a| a.0.to_ascii_lowercase());

    for (dir_name, skill_dir, skill_md) in subdirs {
        let Ok(file) = File::open(&skill_md) else {
            continue;
        };
        let mut buf = [0u8; 4096];
        let Ok(n) = file.take(4096).read(&mut buf) else {
            continue;
        };
        let raw = String::from_utf8_lossy(&buf[..n]);
        let (name, full_desc) = parse_skill_frontmatter_raw(&dir_name, &raw);
        let key = name.to_ascii_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let is_symlink = fs::symlink_metadata(&skill_dir)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        let source_hint = if is_symlink {
            extract_symlink_source_hint(&skill_dir)
        } else {
            None
        };
        let repo_group = match category {
            SkillCategory::Builtin => SkillCategory::Builtin.title().to_string(),
            SkillCategory::Workspace => SkillCategory::Workspace.title().to_string(),
            SkillCategory::ThirdParty => {
                detect_third_party_repo_group(&skill_dir, &dir_name, &name, &raw, lock_sources)
            }
        };
        out.push(CategorizedSkillEntry {
            name,
            description: crate::markdown::truncate_display_width(&full_desc, 180),
            category,
            is_symlink,
            source_hint,
            repo_group,
            skill_path: skill_dir,
        });
    }
}

/// Discovers categorized skills from built-in, third-party/user, workspace roots, and lockfiles.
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
            workspace_dirs.iter().map(|p| p.as_path()).collect(),
        ),
    ];

    for (cat, roots) in specs {
        let mut seen: HashSet<String> = HashSet::new();
        let mut group: Vec<CategorizedSkillEntry> = Vec::new();
        for root in roots {
            scan_skills_root_into(root, cat, &lock_sources, &mut seen, &mut group);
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

/// Discovers categorized skills from built-in, third-party/user, and workspace roots.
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

/// Discovers categorized skills for the active user/workspace environment.
#[cfg_attr(test, allow(dead_code))]
pub fn discover_categorized_skills(workspace_dir: &str) -> Vec<CategorizedSkillEntry> {
    let builtin_dir = antigravity_cli_dir().map(|d| d.join("builtin").join("skills"));
    let third_party_dir = antigravity_config_dir().map(|d| d.join("skills"));
    let workspace_dirs = workspace_skill_dirs(workspace_dir);
    let mut lock_paths = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        let h = PathBuf::from(home);
        lock_paths.push(h.join(".agents").join(".skill-lock.json"));
        lock_paths.push(h.join(".gemini").join(".skill-lock.json"));
    }
    discover_categorized_skills_from_roots_with_locks(
        builtin_dir.as_deref(),
        third_party_dir.as_deref(),
        &workspace_dirs,
        &lock_paths,
    )
}
