//! Client for the Pi agent sidecar.
//!
//! Workmate runs `pi --mode rpc` as a child process and exchanges one JSON object per line over
//! its stdin and stdout (see Pi's `docs/rpc.md`). This module owns the process, turns Pi's records
//! into [`PiEvent`]s, and sends commands back. It knows nothing about the UI.
//!
//! Tool approval rides on Pi's extension-UI sub-protocol: Workmate's gate extension
//! (`pi/workmate-gate.ts`) calls `ctx.ui.select` with a title starting [`GATE_PREFIX`] before
//! every tool call, Pi forwards that as an `extension_ui_request`, and the host answers with
//! [`Pi::answer_gate`].

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

/// Marks a `select` request from the gate extension; the rest of the title is JSON.
pub const GATE_PREFIX: &str = "workmate-gate:";
pub const GATE_ALLOW: &str = "allow";
pub const GATE_DENY: &str = "deny";

/// Something Pi told us.
#[derive(Clone, Debug, PartialEq)]
pub enum PiEvent {
    /// The agent began working on a prompt.
    AgentStart,
    /// More reply text arrived.
    TextDelta(String),
    /// One assistant message finished; `text` is its authoritative text, `error` a provider failure,
    /// `usage` what the call cost when the provider reported it.
    MessageEnd { text: String, error: Option<String>, usage: Option<crate::budget::Usage> },
    ToolStart { id: String, tool: String, args: Value },
    ToolEnd { id: String, tool: String, is_error: bool, output: String },
    /// Pi has nothing left to do for this prompt.
    Settled { aborted: bool },
    /// The gate extension wants a verdict on a tool call; answer with [`Pi::answer_gate`].
    Gate { request_id: String, tool: String, input: Value },
    /// A message an extension wants shown.
    Notify { message: String, level: String },
    /// A command was rejected (bad model, no key, malformed input...).
    CommandFailed { command: String, error: String },
    /// A line Pi wrote to stderr.
    Diagnostic(String),
    /// Pi's answer to `get_state`: the session file it is writing and its id/name.
    SessionState { session_file: Option<String>, session_id: Option<String>, session_name: Option<String> },
    /// The process ended.
    Exited(Option<i32>),
}

/// Reads the token counts and cost Pi attaches to an assistant message, if present.
fn usage_of(message: &Value) -> Option<crate::budget::Usage> {
    let u = message.get("usage")?;
    let n = |key: &str| u.get(key).and_then(Value::as_u64).unwrap_or(0);
    let cost = u.get("cost").and_then(|c| c.get("total")).and_then(Value::as_f64).unwrap_or(0.0);
    Some(crate::budget::Usage {
        provider: message.get("provider").and_then(Value::as_str).unwrap_or_default().to_owned(),
        model: message.get("model").and_then(Value::as_str).unwrap_or_default().to_owned(),
        input: n("input"),
        output: n("output"),
        cache_read: n("cacheRead"),
        cache_write: n("cacheWrite"),
        cost_usd: cost,
    })
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn s(record: &Value, key: &str) -> String {
    record.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// Turns one stdout line into an event. Records Workmate has no use for return `None`.
pub fn parse_record(line: &str) -> Option<PiEvent> {
    let record: Value = serde_json::from_str(line.trim()).ok()?;
    match record.get("type")?.as_str()? {
        "agent_start" => Some(PiEvent::AgentStart),
        "agent_settled" => Some(PiEvent::Settled { aborted: record.get("aborted").and_then(Value::as_bool).unwrap_or(false) }),
        "message_update" => {
            let update = record.get("assistantMessageEvent")?;
            (update.get("type")?.as_str()? == "text_delta").then(|| PiEvent::TextDelta(s(update, "delta")))
        }
        "message_end" => {
            let message = record.get("message")?;
            if message.get("role").and_then(Value::as_str) != Some("assistant") {
                return None;
            }
            let failed = matches!(message.get("stopReason").and_then(Value::as_str), Some("error"));
            let error = message.get("errorMessage").and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_owned);
            Some(PiEvent::MessageEnd {
                text: text_of(message.get("content").unwrap_or(&Value::Null)),
                error: if failed { Some(error.unwrap_or_else(|| "The model request failed.".into())) } else { error },
                usage: usage_of(message),
            })
        }
        "tool_execution_start" => Some(PiEvent::ToolStart {
            id: s(&record, "toolCallId"),
            tool: s(&record, "toolName"),
            args: record.get("args").cloned().unwrap_or(Value::Null),
        }),
        "tool_execution_end" => Some(PiEvent::ToolEnd {
            id: s(&record, "toolCallId"),
            tool: s(&record, "toolName"),
            is_error: record.get("isError").and_then(Value::as_bool).unwrap_or(false),
            output: record.get("result").map(|r| text_of(r.get("content").unwrap_or(&Value::Null))).unwrap_or_default(),
        }),
        "extension_ui_request" => {
            let id = s(&record, "id");
            match record.get("method")?.as_str()? {
                "select" => {
                    let title = s(&record, "title");
                    let payload: Value = serde_json::from_str(title.strip_prefix(GATE_PREFIX)?).ok()?;
                    Some(PiEvent::Gate { request_id: id, tool: s(&payload, "tool"), input: payload.get("input").cloned().unwrap_or(Value::Null) })
                }
                "notify" => Some(PiEvent::Notify {
                    message: s(&record, "message"),
                    level: record.get("notifyType").and_then(Value::as_str).unwrap_or("info").to_owned(),
                }),
                _ => None,
            }
        }
        "response" => {
            let command = s(&record, "command");
            let success = record.get("success").and_then(Value::as_bool).unwrap_or(false);
            if !success {
                return Some(PiEvent::CommandFailed { command, error: s(&record, "error") });
            }
            if command == "get_state" {
                let data = record.get("data").cloned().unwrap_or(Value::Null);
                let field = |name: &str| data.get(name).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_owned);
                return Some(PiEvent::SessionState {
                    session_file: field("sessionFile"),
                    session_id: field("sessionId"),
                    session_name: field("sessionName"),
                });
            }
            None
        }
        "extension_error" => Some(PiEvent::Diagnostic(format!("extension error: {}", s(&record, "error")))),
        _ => None,
    }
}

/// Whether a dialog request is one Workmate doesn't answer itself and must cancel, so the
/// extension that asked isn't left waiting forever.
fn unanswered_dialog(line: &str) -> Option<String> {
    let record: Value = serde_json::from_str(line.trim()).ok()?;
    if record.get("type")?.as_str()? != "extension_ui_request" {
        return None;
    }
    let method = record.get("method")?.as_str()?;
    let ours = method == "select" && s(&record, "title").starts_with(GATE_PREFIX);
    (matches!(method, "select" | "confirm" | "input" | "editor") && !ours).then(|| s(&record, "id"))
}

/// Which conversation Pi should start in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PiSession {
    /// Continue the most recent session for the working directory (Pi's `--continue`).
    #[default]
    ContinueRecent,
    /// Start a fresh session, with no earlier context.
    New,
    /// Resume a specific session file (Pi's `--session <path>`).
    Resume(PathBuf),
}

/// How to start Pi.
#[derive(Clone, Debug, Default)]
pub struct PiConfig {
    /// The `pi` program (see [`find_pi`]).
    pub program: PathBuf,
    /// Pi's config/auth/session root, separate from the user's own Pi.
    pub agent_dir: PathBuf,
    /// Folder the agent works in.
    pub cwd: PathBuf,
    /// Extensions to load, the approval gate first.
    pub extensions: Vec<PathBuf>,
    pub provider: String,
    pub model: String,
    /// Extra environment, e.g. the provider's API key variable.
    pub env: Vec<(String, String)>,
    /// A file whose contents are appended to Pi's system prompt. A file, not inline text, so the
    /// prompt never has to survive command-line quoting (Pi is a `.cmd` shim on Windows).
    pub persona_file: Option<PathBuf>,
    /// Which conversation Pi should open, if not the most recent one.
    pub session: PiSession,
    /// The reasoning level (`--thinking`); empty leaves Pi's default.
    pub thinking: String,
}

impl PiConfig {
    /// The command-line arguments for this configuration.
    pub fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = ["--mode", "rpc"].map(String::from).into();
        match &self.session {
            PiSession::ContinueRecent => args.push("--continue".to_owned()),
            PiSession::New => {}
            PiSession::Resume(path) => {
                args.push("--session".to_owned());
                args.push(path.to_string_lossy().into_owned());
            }
        }
        args.extend(["--no-context-files".to_owned(), "--no-approve".to_owned()]);
        args.extend(["--agent-dir".to_owned(), self.agent_dir.to_string_lossy().into_owned()]);
        for ext in &self.extensions {
            args.extend(["--extension".to_owned(), ext.to_string_lossy().into_owned()]);
        }
        if !self.model.trim().is_empty() {
            if !self.provider.trim().is_empty() {
                args.extend(["--provider".to_owned(), self.provider.trim().to_owned()]);
            }
            args.extend(["--model".to_owned(), self.model.trim().to_owned()]);
        }
        if matches!(self.thinking.trim(), "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max") {
            args.extend(["--thinking".to_owned(), self.thinking.trim().to_owned()]);
        }
        if let Some(file) = &self.persona_file {
            args.extend(["--append-system-prompt".to_owned(), file.to_string_lossy().into_owned()]);
        }
        args
    }
}

/// Asks a model one question and returns its answer, with no tools, no session and none of the
/// agent's extensions: a separate, short-lived Pi beside the running one. Used for small jobs
/// such as summing up a turn. `config` supplies the program, the agent dir (for the model list
/// and keys), the provider and the environment; `model` overrides its model.
pub fn one_shot(config: &PiConfig, model: &str, system: &str, prompt: &str, timeout: std::time::Duration) -> Result<String, String> {
    use std::io::{Read, Write};
    let mut command = Command::new(&config.program);
    command.args(["--print", "--no-session", "--no-tools", "--no-extensions", "--no-mcp", "--no-skills", "--no-prompt-templates", "--no-context-files", "--no-approve", "--thinking", "off"]);
    command.arg("--agent-dir").arg(&config.agent_dir);
    if !model.trim().is_empty() {
        if !config.provider.trim().is_empty() {
            command.args(["--provider", config.provider.trim()]);
        }
        command.args(["--model", model.trim()]);
    }
    command.args(["--system-prompt", system]);
    // The question goes in on stdin: it is long, and it must not have to survive command-line
    // quoting (Pi is a `.cmd` shim on Windows).
    command.current_dir(&config.cwd).env("PATH", search_path()).envs(config.env.iter().map(|(k, v)| (k, v))).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    std::fs::create_dir_all(&config.cwd).map_err(|e| e.to_string())?;
    let mut child = command.spawn().map_err(|e| format!("could not start Pi: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(prompt.as_bytes()).ok();
    }
    let (mut stdout, mut stderr) = (child.stdout.take().ok_or("no output")?, child.stderr.take().ok_or("no output")?);
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut out, mut err) = (String::new(), String::new());
        stdout.read_to_string(&mut out).ok();
        stderr.read_to_string(&mut err).ok();
        send.send((out, err)).ok();
    });
    let finished = receive.recv_timeout(timeout);
    child.kill().ok();
    let status = child.wait().ok();
    let (out, err) = finished.map_err(|_| "the model took too long".to_owned())?;
    if out.trim().is_empty() {
        let why = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no answer").trim().to_owned();
        return Err(format!("{why}{}", status.filter(|s| !s.success()).map(|s| format!(" ({s})")).unwrap_or_default()));
    }
    Ok(out.trim().to_owned())
}

/// The `PATH` to look for programs on and to give to Pi.
///
/// An app opened from the Finder or the Dock gets a bare `PATH` (`/usr/bin:/bin:...`) without
/// the places Node.js usually lives (Homebrew, nvm, `~/.local/bin`). When `node` is not on the
/// app's own `PATH`, the user's login shell is asked for its `PATH`, once, and that is added.
pub fn search_path() -> &'static std::ffi::OsStr {
    static PATH: std::sync::OnceLock<std::ffi::OsString> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let own = std::env::var_os("PATH").unwrap_or_default();
        let has_node = |path: &std::ffi::OsStr| std::env::split_paths(path).any(|dir| dir.join(if cfg!(windows) { "node.exe" } else { "node" }).is_file());
        if cfg!(windows) || has_node(&own) {
            return own;
        }
        match login_shell_path() {
            Some(shell) => std::env::join_paths(std::env::split_paths(&own).chain(std::env::split_paths(&shell))).unwrap_or(own),
            None => own,
        }
    })
}

/// What `PATH` is in the user's login shell, or `None` if the shell cannot be asked in time.
fn login_shell_path() -> Option<std::ffi::OsString> {
    let shell = std::env::var_os("SHELL").filter(|s| Path::new(s).is_file()).unwrap_or_else(|| "/bin/sh".into());
    // Interactive and login, so both kinds of startup file are read. Markers fence the value off
    // from anything those files print.
    let mut child = Command::new(shell).args(["-ilc", "printf '<<%s>>' \"$PATH\""]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut stdout, &mut text).ok();
        send.send(text).ok();
    });
    let text = receive.recv_timeout(std::time::Duration::from_secs(5)).ok();
    child.kill().ok();
    child.wait().ok();
    let text = text?;
    let path = text.rsplit_once("<<")?.1.split_once(">>")?.0;
    (!path.is_empty()).then(|| path.into())
}

/// Finds the `pi` program: an explicit path, then `WORKMATE_PI`, then `PATH`, then a copy
/// installed beside the app (`pi/node_modules/.bin`).
pub fn find_pi(explicit: &str, near: &[PathBuf]) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["pi.cmd", "pi.exe", "pi.bat"] } else { &["pi"] };
    let explicit = explicit.trim();
    if !explicit.is_empty() {
        return Some(PathBuf::from(explicit)).filter(|p| p.is_file());
    }
    if let Some(path) = std::env::var_os("WORKMATE_PI").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(path);
    }
    let on_path: Vec<PathBuf> = std::env::split_paths(search_path()).collect();
    let local = near.iter().map(|root| root.join("pi").join("node_modules").join(".bin"));
    on_path.into_iter().chain(local).flat_map(|dir| names.iter().map(move |n| dir.join(n))).find(|p| p.is_file())
}

/// A running Pi process.
pub struct Pi {
    child: Mutex<Child>,
    stdin: Mutex<Option<ChildStdin>>,
    next_id: AtomicU64,
}

impl Pi {
    /// Starts Pi and delivers its events to `on_event` from background threads.
    pub fn spawn(config: &PiConfig, on_event: impl Fn(PiEvent) + Send + Sync + 'static) -> std::io::Result<Arc<Pi>> {
        std::fs::create_dir_all(&config.agent_dir)?;
        std::fs::create_dir_all(&config.cwd)?;
        let mut command = Command::new(&config.program);
        command
            .args(config.args())
            .current_dir(&config.cwd)
            // Pi is a Node.js script and starts `node` by name.
            .env("PATH", search_path())
            .envs(config.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flashes up.
        }
        let mut child = command.spawn()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let pi = Arc::new(Pi { child: Mutex::new(child), stdin: Mutex::new(stdin), next_id: AtomicU64::new(1) });
        let on_event = Arc::new(on_event);

        let (reader_pi, reader_cb) = (pi.clone(), on_event.clone());
        std::thread::Builder::new().name("pi-stdout".into()).spawn(move || {
            // `split(b'\n')` frames on LF only, as the protocol requires; U+2028 stays inside a record.
            for line in BufReader::new(stdout).split(b'\n') {
                let Ok(bytes) = line else { break };
                let line = String::from_utf8_lossy(&bytes);
                if let Some(id) = unanswered_dialog(&line) {
                    reader_pi.send(&json!({"type": "extension_ui_response", "id": id, "cancelled": true})).ok();
                }
                if let Some(event) = parse_record(&line) {
                    reader_cb(event);
                }
            }
            let code = reader_pi.child.lock().ok().and_then(|mut c| c.wait().ok()).and_then(|s| s.code());
            reader_cb(PiEvent::Exited(code));
        })?;
        std::thread::Builder::new().name("pi-stderr".into()).spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if !line.trim().is_empty() {
                    on_event(PiEvent::Diagnostic(line));
                }
            }
        })?;
        Ok(pi)
    }

    fn send(&self, record: &Value) -> std::io::Result<()> {
        let mut guard = self.stdin.lock().map_err(|_| std::io::Error::other("pi stdin poisoned"))?;
        let stdin = guard.as_mut().ok_or_else(|| std::io::Error::other("pi is shutting down"))?;
        let mut line = record.to_string();
        line.push('\n');
        stdin.write_all(line.as_bytes())?;
        stdin.flush()
    }

    fn command(&self, mut record: Value) -> std::io::Result<()> {
        record["id"] = json!(format!("wm-{}", self.next_id.fetch_add(1, Ordering::Relaxed)));
        self.send(&record)
    }

    /// Sends the user's words. If the agent is busy, the message steers the current run.
    pub fn prompt(&self, message: &str) -> std::io::Result<()> {
        self.command(json!({"type": "prompt", "message": message, "streamingBehavior": "steer"}))
    }

    /// Stops the current run.
    pub fn abort(&self) -> std::io::Result<()> {
        self.command(json!({"type": "abort"}))
    }

    /// Starts a fresh conversation.
    pub fn new_session(&self) -> std::io::Result<()> {
        self.command(json!({"type": "new_session"}))
    }

    /// Asks which session file Pi is using; answered as [`PiEvent::SessionState`].
    pub fn get_state(&self) -> std::io::Result<()> {
        self.command(json!({"type": "get_state"}))
    }

    /// Answers a [`PiEvent::Gate`].
    pub fn answer_gate(&self, request_id: &str, allow: bool) -> std::io::Result<()> {
        self.send(&json!({"type": "extension_ui_response", "id": request_id, "value": if allow { GATE_ALLOW } else { GATE_DENY }}))
    }

    /// Asks Pi to finish and exit by closing its stdin, then kills it if it lingers.
    pub fn shutdown(&self) {
        if let Ok(mut stdin) = self.stdin.lock() {
            stdin.take();
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            match self.child.try_lock() {
                Ok(mut child) => match child.try_wait() {
                    Ok(Some(_)) | Err(_) => return,
                    Ok(None) => {}
                },
                // The reader thread holds the lock while it waits: the process is already ending.
                Err(_) => return,
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if let Ok(mut child) = self.child.try_lock() {
            child.kill().ok();
        }
    }
}

/// What Pi's model list (`models-store.json` in the agent dir) says a model is: `"chat"`, or
/// `"classifier"` for a decisions model, which the chat endpoint refuses. `None` when the list
/// or the model is not there, which is no reason to refuse anything.
pub fn model_kind(agent_dir: &Path, provider: &str, model: &str) -> Option<String> {
    let store: Value = serde_json::from_str(&std::fs::read_to_string(agent_dir.join("models-store.json")).ok()?).ok()?;
    let listed = store.get(provider)?.get("models")?.as_array()?;
    listed.iter().find(|m| m["id"].as_str() == Some(model))?.get("type")?.as_str().map(str::to_owned)
}

/// Writes Pi's MCP config so the agent can reach Workmate's journal through `workmate mcp` and,
/// when `computer_use` is on, other apps through `workmate computer`.
pub fn write_mcp_config(agent_dir: &Path, workmate_exe: &Path, data_dir: &Path, computer_use: bool, decision_model: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(agent_dir)?;
    let config = json!({ "mcpServers": mcp_servers(workmate_exe, data_dir, computer_use, decision_model) });
    std::fs::write(agent_dir.join("mcp.json"), serde_json::to_string_pretty(&config).map_err(std::io::Error::other)?)
}

fn mcp_servers(workmate_exe: &Path, data_dir: &Path, computer_use: bool, decision_model: &str) -> Value {
    let mut servers = json!({
        "workmate": {
            "command": workmate_exe.to_string_lossy(),
            "args": ["mcp"],
            // Delegated tasks can take minutes; the MCP client's default request timeout is 30s.
            // Longer than the longest wait the tool itself allows, so the tool's own answer
            // ("timed out, they may still be running") arrives instead of a dropped call.
            "timeout": crate::mcp::MAX_DELEGATION_TIMEOUT_SECS + 100,
            "env": { "WORKMATE_HOME": data_dir.to_string_lossy() }
        }
    });
    if computer_use {
        let mut env = json!({ "WORKMATE_HOME": data_dir.to_string_lossy() });
        // The driver reads native Wayland windows only when asked to; without this it sees just
        // the X11 apps running under XWayland.
        if std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t.eq_ignore_ascii_case("wayland")) {
            env["CUA_DRIVER_RS_ENABLE_WAYLAND"] = json!("1");
        }
        if !decision_model.trim().is_empty() {
            env[crate::decisions::MODEL_ENV] = json!(decision_model.trim());
            // A reference Pi fills in from its own environment when it starts the server, so the
            // key itself is never written to this file.
            env[crate::decisions::KEY_ENV] = json!(format!("${{{}}}", crate::decisions::KEY_ENV));
        }
        servers["computer"] = json!({
            "command": workmate_exe.to_string_lossy(),
            "args": ["computer"],
            "env": env,
            // wait_until and operate look and act many times in one call; the MCP client's
            // default would drop them at 30 s.
            "timeout": 600,
            "description": "See and control the apps on the user's computer: list windows, read a window's controls and screenshot, click, type and press keys.",
            // Declared to the model directly, so screenshots come back as images it can see.
            "exposure": "direct"
        });
    }
    servers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_models_kind_comes_from_pis_own_list() {
        let dir = std::env::temp_dir().join(format!("workmate-kind-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(model_kind(&dir, "openrouter", "a/chat"), None, "no list yet");
        std::fs::write(dir.join("models-store.json"), r#"{"openrouter":{"models":[{"type":"chat","id":"a/chat"},{"type":"classifier","id":"~t/jev-latest"}]}}"#).unwrap();
        assert_eq!(model_kind(&dir, "openrouter", "a/chat").as_deref(), Some("chat"));
        assert_eq!(model_kind(&dir, "openrouter", "~t/jev-latest").as_deref(), Some("classifier"));
        assert_eq!(model_kind(&dir, "openrouter", "unknown"), None);
        assert_eq!(model_kind(&dir, "other", "a/chat"), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn streaming_text_and_final_message() {
        let delta = r#"{"type":"message_update","usage":{},"assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"Hello "}}"#;
        assert_eq!(parse_record(delta), Some(PiEvent::TextDelta("Hello ".into())));
        let thinking = r#"{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"hmm"}}"#;
        assert_eq!(parse_record(thinking), None);
        let end = r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"thinking","thinking":"x"},{"type":"text","text":"Hello "},{"type":"text","text":"there"}],"stopReason":"stop"}}"#;
        assert_eq!(parse_record(end), Some(PiEvent::MessageEnd { text: "Hello there".into(), error: None, usage: None }));
        let user = r#"{"type":"message_end","message":{"role":"user","content":"hi"}}"#;
        assert_eq!(parse_record(user), None);
        let failed = r#"{"type":"message_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"401 invalid key"}}"#;
        assert_eq!(parse_record(failed), Some(PiEvent::MessageEnd { text: String::new(), error: Some("401 invalid key".into()), usage: None }));
    }

    #[test]
    fn tool_lifecycle() {
        let start = r#"{"type":"tool_execution_start","toolCallId":"c1","toolName":"bash","args":{"command":"ls -la"}}"#;
        assert_eq!(parse_record(start), Some(PiEvent::ToolStart { id: "c1".into(), tool: "bash".into(), args: json!({"command": "ls -la"}) }));
        let end = r#"{"type":"tool_execution_end","toolCallId":"c1","toolName":"bash","result":{"content":[{"type":"text","text":"out"}],"details":{}},"isError":false}"#;
        assert_eq!(parse_record(end), Some(PiEvent::ToolEnd { id: "c1".into(), tool: "bash".into(), is_error: false, output: "out".into() }));
    }

    #[test]
    fn gate_requests_are_recognised_and_other_dialogs_cancelled() {
        let title = format!("{GATE_PREFIX}{}", json!({"tool": "bash", "input": {"command": "rm x"}}));
        let gate = json!({"type": "extension_ui_request", "id": "u1", "method": "select", "title": title, "options": ["allow", "deny"]}).to_string();
        assert_eq!(parse_record(&gate), Some(PiEvent::Gate { request_id: "u1".into(), tool: "bash".into(), input: json!({"command": "rm x"}) }));
        assert_eq!(unanswered_dialog(&gate), None);
        let other = r#"{"type":"extension_ui_request","id":"u2","method":"confirm","title":"Clear session?"}"#;
        assert_eq!(parse_record(other), None);
        assert_eq!(unanswered_dialog(other), Some("u2".into()));
        let notify = r#"{"type":"extension_ui_request","id":"u3","method":"notify","message":"blocked","notifyType":"warning"}"#;
        assert_eq!(parse_record(notify), Some(PiEvent::Notify { message: "blocked".into(), level: "warning".into() }));
        assert_eq!(unanswered_dialog(notify), None);
    }

    #[test]
    fn the_computer_server_is_configured_only_when_turned_on() {
        let off = mcp_servers(Path::new("/app/workmate"), Path::new("/data"), false, "typesafe/jev-1.14");
        assert_eq!(off.as_object().unwrap().keys().collect::<Vec<_>>(), ["workmate"]);
        let on = mcp_servers(Path::new("/app/workmate"), Path::new("/data"), true, "");
        assert!(on["computer"]["env"].get("OPENROUTER_API_KEY").is_none());
        let deciding = mcp_servers(Path::new("/app/workmate"), Path::new("/data"), true, " typesafe/jev-1.14 ");
        assert_eq!(deciding["computer"]["env"]["WORKMATE_DECISION_MODEL"], "typesafe/jev-1.14");
        assert_eq!(deciding["computer"]["env"]["OPENROUTER_API_KEY"], "${OPENROUTER_API_KEY}", "a reference, never the key");
        assert_eq!(on["computer"]["args"], json!(["computer"]));
        assert_eq!(on["computer"]["exposure"], "direct");
        assert_eq!(on["workmate"], off["workmate"]);
    }

    #[test]
    fn lifecycle_failures_and_noise() {
        assert_eq!(parse_record(r#"{"type":"agent_start"}"#), Some(PiEvent::AgentStart));
        assert_eq!(parse_record(r#"{"type":"agent_settled","aborted":true}"#), Some(PiEvent::Settled { aborted: true }));
        let failed = r#"{"id":"wm-3","type":"response","command":"set_model","success":false,"error":"Model not found"}"#;
        assert_eq!(parse_record(failed), Some(PiEvent::CommandFailed { command: "set_model".into(), error: "Model not found".into() }));
        assert_eq!(parse_record(r#"{"type":"response","command":"prompt","success":true}"#), None);
        assert_eq!(parse_record("not json"), None);
        assert_eq!(parse_record(r#"{"type":"turn_start"}"#), None);
    }

    #[test]
    fn args_isolate_pi_and_only_name_a_model_when_one_is_set() {
        let mut config = PiConfig { agent_dir: "/d/pi".into(), extensions: vec!["/app/gate.ts".into()], provider: "openai".into(), ..Default::default() };
        let args = config.args();
        assert!(args.windows(2).any(|w| w == ["--mode", "rpc"]));
        assert!(args.windows(2).any(|w| w == ["--agent-dir", "/d/pi"]));
        assert!(args.windows(2).any(|w| w == ["--extension", "/app/gate.ts"]));
        assert!(args.contains(&"--no-context-files".to_owned()));
        assert!(!args.contains(&"--provider".to_owned()), "--provider requires --model");
        config.model = "gpt-x".into();
        assert!(!args.contains(&"--thinking".to_owned()));
        config.thinking = " low ".into();
        config.persona_file = Some("/d/pi/persona.md".into());
        let args = config.args();
        assert!(args.windows(2).any(|w| w == ["--provider", "openai"]));
        assert!(args.windows(2).any(|w| w == ["--append-system-prompt", "/d/pi/persona.md"]));
        assert!(args.windows(2).any(|w| w == ["--thinking", "low"]));
    }

    #[test]
    fn pi_can_continue_recent_start_new_or_resume_a_session_file() {
        let base = PiConfig { agent_dir: "/d/pi".into(), ..Default::default() };
        assert!(base.args().contains(&"--continue".to_owned()), "default keeps the old behaviour");
        let new = PiConfig { session: PiSession::New, ..base.clone() };
        let args = new.args();
        assert!(!args.contains(&"--continue".to_owned()) && !args.contains(&"--session".to_owned()), "{args:?}");
        let resume = PiConfig { session: PiSession::Resume("/data/pi/sessions/work/session-1.jsonl".into()), ..base.clone() };
        let args = resume.args();
        assert!(!args.contains(&"--continue".to_owned()));
        assert!(args.windows(2).any(|w| w == ["--session", "/data/pi/sessions/work/session-1.jsonl"]), "{args:?}");
    }

    #[test]
    fn get_state_answers_with_the_current_session() {
        let record = r#"{"type":"response","command":"get_state","success":true,"data":{"sessionFile":"/d/sessions/one.jsonl","sessionId":"abc123","sessionName":"trip"}}"#;
        assert_eq!(parse_record(record), Some(PiEvent::SessionState { session_file: Some("/d/sessions/one.jsonl".into()), session_id: Some("abc123".into()), session_name: Some("trip".into()) }));
        let minimal = r#"{"type":"response","command":"get_state","success":true,"data":{"sessionId":"abc123"}}"#;
        assert_eq!(parse_record(minimal), Some(PiEvent::SessionState { session_file: None, session_id: Some("abc123".into()), session_name: None }));
        let failed = r#"{"type":"response","command":"get_state","success":false,"error":"nope"}"#;
        assert_eq!(parse_record(failed), Some(PiEvent::CommandFailed { command: "get_state".into(), error: "nope".into() }));
    }
    #[test]
    fn assistant_usage_is_parsed_with_cost_and_tokens() {
        let line = r#"{"type":"message_end","message":{"role":"assistant","provider":"openrouter","model":"savant","content":[{"type":"text","text":"Done."}],"usage":{"input":1200,"output":340,"cacheRead":50,"cacheWrite":10,"totalTokens":1600,"cost":{"input":0.01,"output":0.02,"cacheRead":0.001,"cacheWrite":0.002,"total":0.033,"totalFromProvider":true}}}}"#;
        match parse_record(line).unwrap() {
            PiEvent::MessageEnd { text, error, usage } => {
                assert_eq!((text.as_str(), error), ("Done.", None));
                let u = usage.unwrap();
                assert_eq!((u.provider.as_str(), u.model.as_str(), u.input, u.output, u.cache_read, u.cache_write), ("openrouter", "savant", 1200, 340, 50, 10));
                assert!((u.cost_usd - 0.033).abs() < 1e-9);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

}
