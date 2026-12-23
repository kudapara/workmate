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

/// The tools on offer, as MCP `tools/list` reports them.
pub fn tools() -> Value {
    json!([
        tool(
            "journal_search",
            "Full-text search the user's work journal (notes, todos, stickies, focus sessions, past questions and answers). Use this before answering anything about what the user did, noted or planned.",
            json!({"query": {"type": "string", "description": "Words to look for."}, "limit": {"type": "integer", "description": "Max results, default 10."}}),
            &["query"],
        ),
        tool(
            "journal_recent",
            "List recent journal entries, oldest first. Optionally only the last N hours or one kind.",
            json!({
                "hours": {"type": "number", "description": "Only entries from the last N hours."},
                "kind": {"type": "string", "enum": Kind::ALL.map(Kind::as_str)},
                "limit": {"type": "integer", "description": "Max entries, default 30."}
            }),
            &[],
        ),
        tool(
            "journal_add",
            "Save something to the journal for the user: a note, a todo, or a sticky note pinned on their screen.",
            json!({"kind": {"type": "string", "enum": ["note", "todo", "sticky"]}, "text": {"type": "string"}}),
            &["kind", "text"],
        ),
        tool("todo_done", "Mark a todo as done by its id.", json!({"id": {"type": "string"}}), &["id"]),
        tool(
            "pomodoro_start",
            "Start a focus timer on the user's desktop pet.",
            json!({"minutes": {"type": "integer", "description": "Default 25."}, "topic": {"type": "string"}}),
            &[],
        ),
        tool("pomodoro_stop", "Stop the running focus timer.", json!({}), &[]),
    ])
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

/// Runs one tool. `Err` is a message for the model, not a protocol failure.
pub fn call_tool(journal: &Journal, name: &str, args: &Value, now_ms: i64) -> Result<String, String> {
    let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let fail = |e: crate::journal::JournalError| e.to_string();
    match name {
        "journal_search" => {
            let query = text("query").ok_or("query is required")?;
            Ok(listing(&journal.search(query, limit(args, 10)).map_err(fail)?, "No matching entries."))
        }
        "journal_recent" => {
            let kind = match text("kind") {
                Some(k) => Some(Kind::parse(k).ok_or_else(|| format!("unknown kind: {k}"))?),
                None => None,
            };
            let since = args.get("hours").and_then(Value::as_f64).map(|h| now_ms - (h.max(0.0) * 3_600_000.0) as i64);
            let mut entries = journal.recent(500).map_err(fail)?;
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
            let entry = journal.add(kind, body, json!({"by": "agent"}), now_ms).map_err(fail)?;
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
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let (text, is_error) = match call_tool(journal, name, &args, now_ms) {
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
        assert_eq!(names, ["journal_search", "journal_recent", "journal_add", "todo_done", "pomodoro_start", "pomodoro_stop"]);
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
}
