use crate::runtime::antigravity_config_dir;
use crate::runtime::json_store::save_json_atomic;
use crate::runtime::sqlite_repo::generate_session_uuid;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const RATATUI_ASK_ANSWER_PREFIX: &str = "Answered via RatatuiAntiCli interactive popup";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentQuestionItem {
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub is_multi_select: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentQuestionAnswer {
    pub question: String,
    pub selected: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskBridgeRequest {
    pub request_id: String,
    pub session_id: String,
    pub conversation_id: String,
    pub questions: Vec<AgentQuestionItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskBridgeResponse {
    pub cancelled: bool,
    #[serde(default)]
    pub answers: Vec<AgentQuestionAnswer>,
}

#[derive(Debug)]
pub struct IncomingAgentQuestion {
    pub request: AskBridgeRequest,
    pub reply_tx: mpsc::Sender<AskBridgeResponse>,
}

static ACTIVE_ASK_SOCK: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

pub(crate) fn active_ask_sock_slot() -> &'static Mutex<Option<PathBuf>> {
    ACTIVE_ASK_SOCK.get_or_init(|| Mutex::new(None))
}

pub fn set_active_ask_sock(path: Option<PathBuf>) {
    *active_ask_sock_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = path;
}

pub fn active_ask_sock() -> Option<PathBuf> {
    active_ask_sock_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub struct AskQuestionBridgeServer {
    sock_path: PathBuf,
    stop_flag: Arc<AtomicBool>,
}

impl AskQuestionBridgeServer {
    pub fn start_default() -> io::Result<(Self, Receiver<IncomingAgentQuestion>)> {
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let (server, rx) = Self::start_in_dir(&dir)?;
        set_active_ask_sock(Some(server.sock_path.clone()));
        Ok((server, rx))
    }

    pub fn start_in_dir(dir: &Path) -> io::Result<(Self, Receiver<IncomingAgentQuestion>)> {
        use std::os::unix::net::UnixListener;

        fs::create_dir_all(dir)?;
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| (d.as_nanos() & 0xffff_ffff) as u32)
            .unwrap_or(0);
        let sock_path = dir.join(format!("ask_{:x}_{:x}.sock", std::process::id(), nonce));
        let _ = fs::remove_file(&sock_path);

        let listener = UnixListener::bind(&sock_path)?;
        listener.set_nonblocking(true)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600));
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let (tx, rx) = mpsc::channel::<IncomingAgentQuestion>();

        thread::spawn(move || {
            while !stop_clone.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let tx_client = tx.clone();
                        thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                            let mut reader = BufReader::new(&stream);
                            let mut line = String::new();
                            if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                                return;
                            }
                            let Ok(req) = serde_json::from_str::<AskBridgeRequest>(line.trim())
                            else {
                                return;
                            };
                            let (reply_tx, reply_rx) = mpsc::channel::<AskBridgeResponse>();
                            if tx_client
                                .send(IncomingAgentQuestion {
                                    request: req,
                                    reply_tx,
                                })
                                .is_err()
                            {
                                return;
                            }
                            let resp = reply_rx.recv_timeout(Duration::from_secs(295)).unwrap_or(
                                AskBridgeResponse {
                                    cancelled: true,
                                    answers: Vec::new(),
                                },
                            );
                            if let Ok(json) = serde_json::to_string(&resp) {
                                let mut w = &stream;
                                let _ = w.write_all(format!("{json}\n").as_bytes());
                                let _ = w.flush();
                            }
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok((
            Self {
                sock_path,
                stop_flag,
            },
            rx,
        ))
    }

    #[cfg(test)]
    pub fn sock_path(&self) -> &Path {
        &self.sock_path
    }
}

impl Drop for AskQuestionBridgeServer {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        {
            let mut slot = active_ask_sock_slot()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if slot.as_ref() == Some(&self.sock_path) {
                *slot = None;
            }
        }
        let _ = fs::remove_file(&self.sock_path);
    }
}

pub fn global_hooks_json_path() -> Option<PathBuf> {
    antigravity_config_dir().map(|d| d.join("hooks.json"))
}

/// Quotes a filesystem path for POSIX shells using single quotes when it contains spaces
/// or shell metacharacters, while keeping plain safe paths unquoted.
pub fn shell_quote_posix_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    if !s.is_empty()
        && s.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+' | ':' | '@')
        })
    {
        return s.into_owned();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub(crate) fn resolve_hook_target_exe(
    current_exe: &Path,
    prod_exe: Option<&Path>,
) -> Option<PathBuf> {
    let normalized = current_exe.to_string_lossy().replace('\\', "/");
    if normalized.contains("/target/debug/deps/") || normalized.contains("/target/release/deps/") {
        return None;
    }
    if (normalized.contains("/target/debug/") || normalized.contains("/target/release/"))
        && let Some(prod) = prod_exe
        && prod.is_file()
    {
        return Some(prod.to_path_buf());
    }
    Some(current_exe.to_path_buf())
}

pub fn ensure_ask_question_hook_in_path(hooks_path: &Path, exe_path: &Path) -> io::Result<()> {
    let (mut root_map, had_bom) = match fs::read_to_string(hooks_path) {
        Ok(raw) => {
            let has_bom = raw.starts_with('\u{FEFF}');
            let trimmed = raw.trim_start_matches('\u{FEFF}').trim();
            if trimmed.is_empty() {
                (serde_json::Map::new(), has_bom)
            } else {
                match serde_json::from_str::<serde_json::Value>(trimmed) {
                    Ok(serde_json::Value::Object(map)) => (map, has_bom),
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "{} 根节点不是 JSON Object，拒绝覆盖以保护用户配置",
                                hooks_path.display()
                            ),
                        ));
                    }
                    Err(err) => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "解析 {} 失败（{err}），拒绝覆盖以保护用户配置",
                                hooks_path.display()
                            ),
                        ));
                    }
                }
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => (serde_json::Map::new(), false),
        Err(err) => return Err(err),
    };
    let command_str = format!("{} --ask-hook-bridge", shell_quote_posix_path(exe_path));
    let desired_entry = serde_json::json!({
        "PreToolUse": [
            {
                "matcher": "ask_question",
                "hooks": [
                    {
                        "type": "command",
                        "command": command_str,
                        "timeout": 300
                    }
                ]
            }
        ]
    });
    const HOOK_KEY: &str = "ratatui-anticli-ask-question";
    if !had_bom && root_map.get(HOOK_KEY) == Some(&desired_entry) {
        return Ok(());
    }
    root_map.insert(HOOK_KEY.to_string(), desired_entry);
    save_json_atomic(hooks_path, &serde_json::Value::Object(root_map))
}

pub fn ensure_ask_question_hook_registered() -> io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    let Some(hooks_path) = global_hooks_json_path() else {
        return Ok(());
    };
    let exe_path = std::env::current_exe()?;
    let prod_exe = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".local/share/ratatui-anticli/ratatui-anticli"));
    let Some(target_exe) = resolve_hook_target_exe(&exe_path, prod_exe.as_deref()) else {
        return Ok(());
    };
    ensure_ask_question_hook_in_path(&hooks_path, &target_exe)
}

pub fn parse_ask_question_hook_stdin(
    raw: &str,
    env_session_id: Option<&str>,
) -> Option<AskBridgeRequest> {
    let val = serde_json::from_str::<serde_json::Value>(raw.trim()).ok()?;
    let tc = val.get("toolCall")?;
    let name = tc.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
    if name != "ask_question" {
        return None;
    }
    let conversation_id = val
        .get("conversationId")
        .or_else(|| val.get("conversation_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let request_id = tc
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(generate_session_uuid);
    let session_id = env_session_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| conversation_id.clone());

    let raw_questions = tc.get("args").and_then(|a| a.get("questions"))?;
    let parsed_questions: Vec<AgentQuestionItem> = match raw_questions {
        serde_json::Value::Array(_) => serde_json::from_value(raw_questions.clone()).ok()?,
        serde_json::Value::String(s) => serde_json::from_str(s).ok()?,
        _ => return None,
    };
    let questions: Vec<AgentQuestionItem> = parsed_questions
        .into_iter()
        .map(|mut q| {
            q.question = q.question.trim().to_string();
            q.options = q
                .options
                .into_iter()
                .map(|o| o.trim().to_string())
                .filter(|o| !o.is_empty())
                .collect();
            q
        })
        .filter(|q| !q.question.is_empty())
        .collect();
    if questions.is_empty() {
        return None;
    }
    Some(AskBridgeRequest {
        request_id,
        session_id,
        conversation_id,
        questions,
    })
}

pub fn format_ask_hook_decision_json(resp: &AskBridgeResponse) -> String {
    if resp.cancelled {
        return serde_json::json!({
            "decision": "deny",
            "reason": format!(
                "{RATATUI_ASK_ANSWER_PREFIX}: User dismissed/cancelled the question dialog without choosing an option. Please proceed with your best judgment or ask in plain text."
            )
        })
        .to_string();
    }
    let mut lines = vec![format!(
        "{RATATUI_ASK_ANSWER_PREFIX} (do not re-call ask_question for these questions):"
    )];
    for (idx, ans) in resp.answers.iter().enumerate() {
        let joined = if ans.selected.is_empty() {
            "(skipped)".to_string()
        } else {
            ans.selected.join(", ")
        };
        lines.push(format!("Q{} ({}): {}", idx + 1, ans.question, joined));
    }
    serde_json::json!({
        "decision": "deny",
        "reason": lines.join("\n"),
    })
    .to_string()
}

pub fn run_ask_hook_bridge_with_sock(
    stdin_raw: &str,
    sock_path: Option<&Path>,
    env_session_id: Option<&str>,
) -> String {
    let allow_json = "{\"decision\":\"allow\"}".to_string();
    let Some(sock) = sock_path else {
        return allow_json;
    };
    let Some(req) = parse_ask_question_hook_stdin(stdin_raw, env_session_id) else {
        return allow_json;
    };
    let Ok(stream) = std::os::unix::net::UnixStream::connect(sock) else {
        return allow_json;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_read_timeout(Some(Duration::from_secs(295)));
    let Ok(payload) = serde_json::to_string(&req) else {
        return allow_json;
    };
    let mut writer = &stream;
    if writer.write_all(format!("{payload}\n").as_bytes()).is_err() || writer.flush().is_err() {
        return allow_json;
    }
    let mut reader = BufReader::new(&stream);
    let mut resp_line = String::new();
    if reader.read_line(&mut resp_line).is_err() || resp_line.trim().is_empty() {
        return allow_json;
    }
    let Ok(resp) = serde_json::from_str::<AskBridgeResponse>(resp_line.trim()) else {
        return allow_json;
    };
    format_ask_hook_decision_json(&resp)
}

pub fn run_ask_hook_bridge_stdio() -> io::Result<()> {
    let mut stdin_raw = String::new();
    io::stdin().read_to_string(&mut stdin_raw)?;
    let sock_path = std::env::var_os("RATATUI_ANTICLI_ASK_SOCK")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let env_session_id = std::env::var("RATATUI_ANTICLI_SESSION_ID").ok();
    let out =
        run_ask_hook_bridge_with_sock(&stdin_raw, sock_path.as_deref(), env_session_id.as_deref());
    let mut stdout = io::stdout();
    writeln!(stdout, "{out}")?;
    stdout.flush()
}
