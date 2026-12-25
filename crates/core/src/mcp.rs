//! A small MCP server that lets the agent read and write the journal and drive the timer.
//!
//! Pi starts it as `workmate mcp` and speaks JSON-RPC 2.0 over stdio, one message per line. It
//! shares the journal file with the running app; things only the app can do (starting the timer
//! the pet shows) are left as requests the app picks up.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

use crate::journal::{Entry, Journal, Kind};

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required }
    })
}

/// Optional `space` argument shared by the journal tools.
pub fn space_arg() -> Value {
    json!({
        "type": "string",
        "description": "Space handle, name or id to act in; \"all\" searches every space. Defaults to the space this agent runs in, or all spaces in the hub."
    })
}

/// The tools on offer, as MCP `tools/list` reports them.
pub fn tools() -> Value {
    let space = space_arg();
    json!([
        tool(
            "journal_search",
            "Full-text search the user's work journal (notes, todos, stickies, focus sessions, past questions and answers). Use this before answering anything about what the user did, noted or planned.",
            json!({"query": {"type": "string", "description": "Words to look for."}, "limit": {"type": "integer", "description": "Max results, default 10."}, "space": space}),
            &["query"],
        ),
        tool(
            "journal_recent",
            "List recent journal entries, oldest first. Optionally only the last N hours or one kind.",
            json!({
                "hours": {"type": "number", "description": "Only entries from the last N hours."},
                "kind": {"type": "string", "enum": Kind::ALL.map(Kind::as_str)},
                "limit": {"type": "integer", "description": "Max entries, default 30."},
                "space": space
            }),
            &[],
        ),
        tool(
            "journal_add",
            "Save something to the journal for the user: a note, a todo, or a sticky note pinned on their screen.",
            json!({"kind": {"type": "string", "enum": ["note", "todo", "sticky"]}, "text": {"type": "string"}, "space": space}),
            &["kind", "text"],
        ),
        tool("todo_done", "Mark a todo as done by its id.", json!({"id": {"type": "string"}, "space": space}), &["id"]),
        tool(
            "spaces_list",
            "List the user's spaces (projects): name, handle, purpose and which are active. Use this when the user mentions a project or asks what spaces exist.",
            json!({}),
            &[],
        ),
        tool(
            "pomodoro_start",
            "Start a focus timer on the user's desktop pet.",
            json!({"minutes": {"type": "integer", "description": "Default 25."}, "topic": {"type": "string"}}),
            &[],
        ),
        tool("pomodoro_stop", "Stop the running focus timer.", json!({}), &[]),
        tool(
            "delegate_task",
            "Delegate focused work to separate worker agents. Each worker gets a fresh conversation with the same tools and its own approvals; only its final report and a runtime receipt come back. Include everything the worker needs in goal and context, since it cannot see this conversation and cannot ask the user questions. Pass tasks to run several workers in parallel. Workers share this computer's one screen, mouse and keyboard: never give tasks that control apps on screen to more than one worker at a time.",
            json!({
                "goal": {"type": "string", "description": "What the worker should accomplish. Required unless tasks is given."},
                "context": {"type": "string", "description": "Everything the worker needs: paths, errors, findings, constraints."},
                "role": {"type": "string", "description": "Optional short role label, e.g. researcher, reviewer, coder."},
                "tasks": {
                    "type": "array",
                    "description": "Run several independent tasks in parallel instead of one goal.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "goal": {"type": "string"},
                            "context": {"type": "string"},
                            "role": {"type": "string"}
                        },
                        "required": ["goal"]
                    }
                },
                "worktree": {"type": "boolean", "description": "Give each worker its own git worktree when the working folder is a git repository, so parallel writers do not collide."},
                "timeout_seconds": {"type": "integer", "description": "How long to wait for results (default 900, max 3600)."}
            }),
            &[],
        ),
    ])
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

/// Default and maximum time `delegate_task` waits for the app to run the workers.
pub const DELEGATION_TIMEOUT_SECS: u64 = 900;
pub const MAX_DELEGATION_TIMEOUT_SECS: u64 = 3600;

/// Who is calling `delegate_task` and what the limits are, read from the agent's environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegateEnv {
    pub parent: String,
    pub depth: usize,
    pub max_depth: usize,
    pub max_children: usize,
}

impl DelegateEnv {
    pub fn from_env() -> DelegateEnv {
        DelegateEnv {
            parent: std::env::var("WORKMATE_AGENT_SESSION").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "primary".to_owned()),
            depth: env_usize("WORKMATE_AGENT_DEPTH", 0),
            max_depth: env_usize("WORKMATE_MAX_DEPTH", 1).max(1),
            max_children: env_usize("WORKMATE_MAX_CHILDREN", 3).max(1),
        }
    }
}

/// Runs the `delegate_task` tool: asks the app to start workers through the shared journal, then
/// waits for each to finish and returns its final report and receipt.
fn delegate_task(journal: &Journal, args: &Value, now_ms: i64) -> Result<String, String> {
    delegate_task_with(journal, args, now_ms, &DelegateEnv::from_env())
}

fn delegate_task_with(journal: &Journal, args: &Value, now_ms: i64, env: &DelegateEnv) -> Result<String, String> {
    let depth = env.depth;
    let max_depth = env.max_depth.max(1);
    if depth >= max_depth {
        return Err(format!(
            "Delegation depth limit reached (this agent is at depth {depth} and the limit is {max_depth}). Do this task yourself, or report back to the parent agent."
        ));
    }
    let parent = env.parent.clone();
    let max_children = env.max_children.max(1);
    let worktree = args.get("worktree").and_then(Value::as_bool).unwrap_or(false);

    let mut tasks: Vec<(String, String, String)> = Vec::new();
    if let Some(list) = args.get("tasks").and_then(Value::as_array) {
        for item in list {
            let goal = item.get("goal").and_then(Value::as_str).map(str::trim).unwrap_or("");
            if goal.is_empty() {
                return Err("every task in tasks needs a non-empty goal".into());
            }
            let context = item.get("context").and_then(Value::as_str).unwrap_or("").trim();
            let role = item.get("role").and_then(Value::as_str).unwrap_or("").trim();
            tasks.push((goal.to_owned(), context.to_owned(), role.to_owned()));
        }
    }
    if tasks.is_empty() {
        let goal = args.get("goal").and_then(Value::as_str).map(str::trim).unwrap_or("");
        if goal.is_empty() {
            return Err("goal is required (or pass a tasks array)".into());
        }
        let context = args.get("context").and_then(Value::as_str).unwrap_or("").trim();
        let role = args.get("role").and_then(Value::as_str).unwrap_or("").trim();
        tasks.push((goal.to_owned(), context.to_owned(), role.to_owned()));
    }
    let active = journal.active_delegations().map_err(|e| e.to_string())?;
    if active + tasks.len() > max_children {
        return Err(format!(
            "Too many subagents: {active} already requested or running and {} asked for, but the limit is {max_children}. Wait for some to finish, or ask for fewer tasks.",
            tasks.len()
        ));
    }
    // No space is the hub, which is not the Inbox space.
    let space = env_space().unwrap_or_default();
    let mut ids = Vec::with_capacity(tasks.len());
    for (goal, context, role) in &tasks {
        ids.push(journal.add_delegation_in(&space, &parent, goal, context, role, worktree, now_ms).map_err(|e| e.to_string())?);
    }
    let timeout_secs = args
        .get("timeout_seconds")
        .and_then(Value::as_u64)
        .unwrap_or(DELEGATION_TIMEOUT_SECS)
        .clamp(5, MAX_DELEGATION_TIMEOUT_SECS);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    let mut results: Vec<Option<crate::journal::Delegation>> = vec![None; ids.len()];
    loop {
        let mut done = 0;
        for (i, id) in ids.iter().enumerate() {
            if results[i].is_some() {
                done += 1;
                continue;
            }
            if let Some(d) = journal.get_delegation(id).map_err(|e| e.to_string())? {
                if matches!(d.status.as_str(), "done" | "failed" | "cancelled") {
                    results[i] = Some(d);
                    done += 1;
                }
            }
        }
        if done == ids.len() {
            break;
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!("Timed out after {timeout_secs}s waiting for {} delegated task(s). They may still be running; check Workmate's Agents tab.", ids.len() - done));
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    let total = results.len();
    let mut out = String::new();
    for (i, d) in results.into_iter().enumerate() {
        let Some(d) = d else { continue };
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&crate::delegation::result_text(
            if total > 1 { Some((i + 1, total)) } else { None },
            &d.role,
            &d.goal,
            &d.status,
            &d.result,
            &d.error,
            &d.receipt,
            d.worktree.as_deref(),
        ));
    }
    Ok(out)
}

fn line(entry: &Entry) -> String {
    let done = if entry.done { " (done)" } else { "" };
    format!("[{}] {} UTC {}: {}{done}", entry.id, crate::format_stamp(entry.created_at, 0), entry.kind.as_str(), entry.body)
}

fn listing(entries: &[Entry], empty: &str) -> String {
    if entries.is_empty() { empty.to_owned() } else { entries.iter().map(line).collect::<Vec<_>>().join("\n") }
}

fn limit(args: &Value, default: usize) -> usize {
    args.get("limit").and_then(Value::as_u64).map(|n| n.clamp(1, 200) as usize).unwrap_or(default)
}

/// The space an agent process is scoped to, set by the app as `WORKMATE_SPACE` (a space id).
pub fn env_space() -> Option<String> {
    std::env::var("WORKMATE_SPACE").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// The spaces open in the app when this agent started, set as `WORKMATE_ACTIVE_SPACES` (space
/// ids, comma-separated). Empty in the hub.
pub fn env_active_spaces() -> Vec<String> {
    std::env::var("WORKMATE_ACTIVE_SPACES").ok().map(|s| s.split(',').map(|x| x.trim().to_owned()).filter(|x| !x.is_empty()).collect()).unwrap_or_default()
}

/// The tools a space allows, set as `WORKMATE_TOOLS` (tool names, comma-separated) when the
/// space has an allowlist. `None` allows every tool.
pub fn env_tools() -> Option<Vec<String>> {
    std::env::var("WORKMATE_TOOLS").ok().map(|s| s.split(',').map(|x| x.trim().to_owned()).filter(|x| !x.is_empty()).collect())
}

/// Whether `name` may be offered and called under an allowlist (`None` allows everything).
pub fn tool_allowed(allowed: Option<&[String]>, name: &str) -> bool {
    allowed.is_none_or(|list| list.iter().any(|t| t == name))
}

/// Works out which spaces a reading tool covers; an empty list means every space (the hub). An
/// explicit `space` argument wins. Without one the call covers every active space, as the user's
/// own `find` and `todos` do, and falls back to the agent's own space.
fn read_scope(journal: &Journal, args: &Value, env: Option<&str>, active: &[String]) -> Result<Vec<String>, String> {
    let explicit = args.get("space").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    if explicit.is_none() && !active.is_empty() {
        let live = journal.spaces(false).map_err(|e| e.to_string())?;
        let mut ids: Vec<String> = active.iter().filter(|id| live.iter().any(|s| &s.id == *id)).cloned().collect();
        if let Some(own) = env.filter(|id| !ids.iter().any(|x| x == id) && live.iter().any(|s| s.id == *id)) {
            ids.push(own.to_owned());
        }
        if !ids.is_empty() {
            return Ok(ids);
        }
    }
    Ok(resolve_scope(journal, args, env)?.into_iter().collect())
}

/// Works out which space a tool call acts in. `Ok(None)` means every space (the hub). An explicit
/// `space` argument wins over the agent's own scope; `"all"` widens to the hub.
fn resolve_scope(journal: &Journal, args: &Value, env: Option<&str>) -> Result<Option<String>, String> {
    let explicit = args.get("space").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let wanted = match explicit {
        Some(s) if matches!(s.to_lowercase().as_str(), "all" | "hub" | "*") => return Ok(None),
        Some(s) => s.to_owned(),
        None => match env {
            Some(id) => id.to_owned(),
            None => return Ok(None),
        },
    };
    match journal.find_space(&wanted).map_err(|e| e.to_string())? {
        Some(space) => Ok(Some(space.id)),
        None => Err(format!("No space called \"{wanted}\". Use spaces_list to see them.")),
    }
}

/// Runs one tool. `Err` is a message for the model, not a protocol failure.
pub fn call_tool(journal: &Journal, name: &str, args: &Value, now_ms: i64) -> Result<String, String> {
    let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let fail = |e: crate::journal::JournalError| e.to_string();
    match name {
        "journal_search" => {
            let query = text("query").ok_or("query is required")?;
            let scope = read_scope(journal, args, env_space().as_deref(), &env_active_spaces())?;
            Ok(listing(&journal.search_any(&scope, query, limit(args, 10)).map_err(fail)?, "No matching entries."))
        }
        "journal_recent" => {
            let kind = match text("kind") {
                Some(k) => Some(Kind::parse(k).ok_or_else(|| format!("unknown kind: {k}"))?),
                None => None,
            };
            let since = args.get("hours").and_then(Value::as_f64).map(|h| now_ms - (h.max(0.0) * 3_600_000.0) as i64);
            let scope = read_scope(journal, args, env_space().as_deref(), &env_active_spaces())?;
            let mut entries = journal.recent_any(&scope, 500).map_err(fail)?;
            entries.retain(|e| kind.is_none_or(|k| e.kind == k) && since.is_none_or(|s| e.created_at >= s));
            entries.truncate(limit(args, 30));
            entries.reverse();
            Ok(listing(&entries, "No entries."))
        }
        "journal_add" => {
            let kind = match text("kind") {
                Some("note") => Kind::Note,
                Some("todo") => Kind::Todo,
                Some("sticky") => Kind::Sticky,
                _ => return Err("kind must be note, todo or sticky".into()),
            };
            let body = text("text").ok_or("text is required")?;
            let space = resolve_scope(journal, args, env_space().as_deref())?.unwrap_or_else(|| crate::spaces::INBOX_ID.to_owned());
            let entry = journal.add_in(&space, kind, body, json!({"by": "agent"}), now_ms).map_err(fail)?;
            Ok(format!("Saved {} {}.", kind.as_str(), entry.id))
        }
        "todo_done" => {
            let id = text("id").ok_or("id is required")?;
            match journal.get(id).map_err(fail)? {
                Some(e) if e.kind == Kind::Todo => {
                    journal.set_done(id, true, now_ms).map_err(fail)?;
                    Ok(format!("Marked done: {}", e.body))
                }
                _ => Err(format!("no todo with id {id}")),
            }
        }
        "spaces_list" => {
            let active = env_active_spaces();
            let all = journal.spaces(false).map_err(fail)?;
            if all.is_empty() {
                Ok("No spaces yet.".into())
            } else {
                Ok(all
                    .iter()
                    .map(|s| {
                        let mark = if active.iter().any(|a| a == &s.id || a == &s.handle) { "*" } else { "-" };
                        let purpose = if s.purpose.is_empty() { String::new() } else { format!(" — {}", s.purpose) };
                        let here = match env_space() {
                            Some(env) if env == s.id => " (this agent's space)",
                            _ => "",
                        };
                        format!("{mark} {} (@{}){purpose}{here}", s.name, s.handle)
                    })
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
        }
        "pomodoro_start" => {
            let minutes = args.get("minutes").and_then(Value::as_u64).unwrap_or(25).clamp(1, 180);
            let topic = text("topic").unwrap_or("");
            journal.push_request("pomodoro_start", json!({"minutes": minutes, "topic": topic}), now_ms).map_err(fail)?;
            Ok(format!("Starting a {minutes} minute focus timer."))
        }
        "pomodoro_stop" => {
            journal.push_request("pomodoro_stop", json!({}), now_ms).map_err(fail)?;
            Ok("Stopping the timer.".into())
        }
        "delegate_task" => delegate_task(journal, args, now_ms),
        other => Err(format!("unknown tool: {other}")),
    }
}

/// Handles one JSON-RPC message. Notifications produce no reply.
pub fn handle(journal: &Journal, message: &Value, now_ms: i64) -> Option<Value> {
    let id = message.get("id").cloned()?;
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => json!({
            "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-06-18"),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "workmate", "version": env!("CARGO_PKG_VERSION") },
            "instructions": "The user's local work journal and focus timer. Search the journal before answering questions about their work."
        }),
        "ping" => json!({}),
        "tools/list" => {
            let allowed = env_tools();
            let offered: Vec<Value> = tools().as_array().cloned().unwrap_or_default().into_iter().filter(|t| tool_allowed(allowed.as_deref(), t["name"].as_str().unwrap_or(""))).collect();
            json!({ "tools": offered })
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let outcome = if tool_allowed(env_tools().as_deref(), name) { call_tool(journal, name, &args, now_ms) } else { Err(format!("{name} is not available in this space.")) };
            let (text, is_error) = match outcome {
                Ok(text) => (text, false),
                Err(text) => (text, true),
            };
            json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
        }
        _ => {
            return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {method}")}}));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// Serves until `input` closes.
pub fn serve(journal: &Journal, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => handle(journal, &message, crate::now_ms()),
            Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}})),
        };
        if let Some(reply) = reply {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(journal: &Journal, name: &str, args: Value) -> Value {
        let msg = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": name, "arguments": args}});
        handle(journal, &msg, 10 * 3_600_000).unwrap()["result"].clone()
    }

    #[test]
    fn handshake_and_tool_list() {
        let j = Journal::in_memory().unwrap();
        let init = handle(&j, &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}), 0).unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "workmate");
        assert_eq!(handle(&j, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), 0), None);
        let list = handle(&j, &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}), 0).unwrap();
        let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["journal_search", "journal_recent", "journal_add", "todo_done", "spaces_list", "pomodoro_start", "pomodoro_stop", "delegate_task"]);
        let unknown = handle(&j, &json!({"jsonrpc": "2.0", "id": 3, "method": "resources/list"}), 0).unwrap();
        assert_eq!(unknown["error"]["code"], -32601);
    }

    #[test]
    fn the_agent_can_save_find_and_finish_things() {
        let j = Journal::in_memory().unwrap();
        let saved = call(&j, "journal_add", json!({"kind": "todo", "text": "renew the API key"}));
        assert_eq!(saved["isError"], false);
        let id = j.recent(1).unwrap()[0].id.clone();
        let found = call(&j, "journal_search", json!({"query": "api key"}));
        assert!(found["content"][0]["text"].as_str().unwrap().contains("todo: renew the API key"));
        assert_eq!(call(&j, "todo_done", json!({"id": id}))["isError"], false);
        assert!(j.recent(1).unwrap()[0].done);
        assert!(call(&j, "journal_recent", json!({"kind": "todo"}))["content"][0]["text"].as_str().unwrap().ends_with("(done)"));
        assert_eq!(call(&j, "todo_done", json!({"id": "nope"}))["isError"], true);
        assert_eq!(call(&j, "journal_add", json!({"kind": "focus", "text": "x"}))["isError"], true);
        assert_eq!(call(&j, "journal_search", json!({}))["isError"], true);
    }

    #[test]
    fn recent_filters_by_age() {
        let j = Journal::in_memory().unwrap();
        j.add(Kind::Note, "old", json!({}), 1 * 3_600_000).unwrap();
        j.add(Kind::Note, "new", json!({}), 9 * 3_600_000 + 1_800_000).unwrap();
        let text = call(&j, "journal_recent", json!({"hours": 1}))["content"][0]["text"].as_str().unwrap().to_owned();
        assert!(text.contains("new") && !text.contains("old"), "{text}");
    }

    #[test]
    fn timer_tools_leave_requests_for_the_app() {
        let j = Journal::in_memory().unwrap();
        call(&j, "pomodoro_start", json!({"minutes": 999, "topic": "deep work"}));
        call(&j, "pomodoro_stop", json!({}));
        let requests = j.take_requests().unwrap();
        assert_eq!(requests[0].payload, json!({"minutes": 180, "topic": "deep work"}));
        assert_eq!(requests[1].action, "pomodoro_stop");
    }

    #[test]
    fn delegate_task_checks_goal_depth_and_limit_before_asking_the_app() {
        let db = std::env::temp_dir().join(format!("workmate-mcp-depth-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let j = Journal::open(&db).unwrap();
        let open = |depth, max_depth, max_children| DelegateEnv { parent: "parent-1".into(), depth, max_depth, max_children };
        // Empty goal is refused without creating anything.
        assert!(delegate_task_with(&j, &json!({}), 1, &open(0, 1, 3)).unwrap_err().contains("goal is required"));
        assert!(delegate_task_with(&j, &json!({"tasks": [{"context": "x"}]}), 1, &open(0, 1, 3)).unwrap_err().contains("non-empty goal"));
        // At/over the depth limit, a worker cannot delegate further.
        let refused = delegate_task_with(&j, &json!({"goal": "do it"}), 1, &open(1, 1, 3)).unwrap_err();
        assert!(refused.contains("depth limit"), "{refused}");
        assert!(j.requested_delegations().unwrap().is_empty());
        // The concurrency limit is enforced explicitly, never by silently dropping tasks.
        j.add_delegation("p", "already running", "", "", false, 1).unwrap();
        j.add_delegation("p", "already running too", "", "", false, 2).unwrap();
        let too_many = delegate_task_with(&j, &json!({"goal": "do it"}), 3, &open(0, 1, 2)).unwrap_err();
        assert!(too_many.contains("Too many subagents"), "{too_many}");
        assert_eq!(j.requested_delegations().unwrap().len(), 2, "nothing was added");
        // A raised depth limit lets a child ask for nested work, recorded under its own session id.
        let worker_db = db.clone();
        let handle = std::thread::spawn(move || {
            let worker = Journal::open(&worker_db).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                if let Some(d) = worker.requested_delegations().unwrap().into_iter().find(|d| d.parent_id == "child-a") {
                    worker.finish_delegation(&d.id, "done", "Nested done.", "", "", None, 5).unwrap();
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("nested request never arrived");
        });
        let out = delegate_task_with(&j, &json!({"goal": "nested"}), 4, &DelegateEnv { parent: "child-a".into(), depth: 1, max_depth: 2, max_children: 3 }).unwrap();
        handle.join().unwrap();
        assert!(out.contains("Nested done."), "{out}");
        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn delegate_task_returns_the_workers_report_and_receipt() {
        use crate::delegation::{receipt, result_text};
        let db = std::env::temp_dir().join(format!("workmate-mcp-result-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let j = Journal::open(&db).unwrap();
        let worker_db = db.clone();
        let handle = std::thread::spawn(move || {
            // Stands in for the app: claim the request, finish it, and write the result.
            let worker = Journal::open(&worker_db).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                if let Some(d) = worker.requested_delegations().unwrap().into_iter().next() {
                    worker.claim_delegation(&d.id, 10).unwrap();
                    let r = receipt(&[crate::progress::Step { what: "bash: cargo test".into(), failed: None }], Some("Done in 1s · 1 command"));
                    worker.finish_delegation(&d.id, "done", "All tests pass.", "", &r, Some("child-1"), 20).unwrap();
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("the app never saw the request");
        });
        let env = DelegateEnv { parent: "parent-1".into(), depth: 0, max_depth: 1, max_children: 3 };
        let out = delegate_task_with(&j, &json!({"goal": "Run the tests", "context": "repo at /tmp/x", "role": "tester"}), 1, &env).unwrap();
        handle.join().unwrap();
        let expected = result_text(
            None,
            "tester",
            "Run the tests",
            "done",
            "All tests pass.",
            "",
            &receipt(&[crate::progress::Step { what: "bash: cargo test".into(), failed: None }], Some("Done in 1s · 1 command")),
            None,
        );
        assert_eq!(out, expected);
        assert!(out.contains("Final report:") && out.contains("Receipt from Workmate"));
        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn serve_answers_line_by_line_and_survives_garbage() {
        let j = Journal::in_memory().unwrap();
        let input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n\nnot json\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n";
        let mut out = Vec::new();
        serve(&j, &input[..], &mut out).unwrap();
        let lines: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
        assert_eq!(lines[1]["error"]["code"], -32700);
    }
    #[test]
    fn journal_tools_act_in_the_named_space_or_the_agents_own() {
        let j = Journal::in_memory().unwrap();
        let dev = j.create_space("Workmate Dev", "", 1).unwrap();
        j.add(Kind::Note, "hub note", json!({}), 2).unwrap();
        call(&j, "journal_add", json!({"kind": "note", "text": "dev note", "space": "workmate-dev"}));
        let dev_entry = j.recent(1).unwrap()[0].clone();
        assert_eq!(dev_entry.space_id, dev.id);
        let in_dev = call(&j, "journal_search", json!({"query": "note", "space": "workmate"}));
        let text = in_dev["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("dev note") && !text.contains("hub note"), "{text}");
        let all = call(&j, "journal_search", json!({"query": "note", "space": "all"}));
        let text = all["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("dev note") && text.contains("hub note"), "{text}");
        assert_eq!(call(&j, "journal_search", json!({"query": "note", "space": "nope"}))["isError"], true);
        let listed = call(&j, "spaces_list", json!({}));
        let text = listed["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("Workmate Dev (@workmate-dev)"), "{text}");
    }

    #[test]
    fn reads_cover_every_active_space_and_allowlists_hide_tools() {
        let j = Journal::in_memory().unwrap();
        let dev = j.create_space("Dev", "", 1).unwrap();
        let life = j.create_space("Life", "", 2).unwrap();
        let other = j.create_space("Other", "", 3).unwrap();
        let none = json!({});
        // Life is current, dev is also active: a read without `space` covers both.
        let active = vec![dev.id.clone(), life.id.clone()];
        assert_eq!(read_scope(&j, &none, Some(&life.id), &active).unwrap(), active);
        // An explicit space wins, and "all" widens to the hub.
        assert_eq!(read_scope(&j, &json!({"space": "other"}), Some(&life.id), &active).unwrap(), vec![other.id.clone()]);
        assert!(read_scope(&j, &json!({"space": "all"}), Some(&life.id), &active).unwrap().is_empty());
        // Archived spaces drop out; with none left the agent's own space is the scope.
        j.archive_space(&dev.id, 4).unwrap();
        assert_eq!(read_scope(&j, &none, Some(&life.id), &[dev.id.clone()]).unwrap(), vec![life.id.clone()]);
        assert!(read_scope(&j, &none, None, &[]).unwrap().is_empty(), "the hub reads everything");
        // Writes still go to the one space the agent runs in.
        assert_eq!(resolve_scope(&j, &none, Some(&life.id)).unwrap(), Some(life.id.clone()));

        let list = vec!["journal_search".to_owned()];
        assert!(tool_allowed(Some(&list), "journal_search") && !tool_allowed(Some(&list), "journal_add"));
        assert!(tool_allowed(None, "journal_add"));
        assert!(!tool_allowed(Some(&[]), "journal_search"), "an empty allowlist allows nothing");
    }

}
