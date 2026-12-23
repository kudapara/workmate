//! End-to-end check of the approval gate against the real Pi agent.
//!
//! It starts Pi in RPC mode with Workmate's gate extension and a fake local model that asks to
//! run one shell command, then checks that the command runs only when Workmate says "allow".
//!
//! Needs Node.js and Pi installed in `pi/` (`cd pi && npm install --ignore-scripts`), so it is
//! ignored by default. Run it with: `cargo test -p workmate-core --test pi_gate -- --ignored`

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use workmate_core::pi::{Pi, PiConfig, PiEvent, find_pi};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

struct FakeModel {
    child: Child,
    port: u16,
}

impl FakeModel {
    fn start(command: &str) -> FakeModel {
        let node = std::env::split_paths(workmate_core::pi::search_path()).map(|dir| dir.join("node")).find(|p| p.is_file()).expect("node is installed");
        let mut child = Command::new(node)
            .arg(repo_root().join("pi/test/fake-openai.mjs"))
            .env("FAKE_COMMAND", command)
            .stdout(Stdio::piped())
            .spawn()
            .expect("node is installed");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        FakeModel { port: line.trim().parse().expect("the fake model prints its port"), child }
    }
}

impl Drop for FakeModel {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

/// Runs one prompt to completion, answering the gate with `allow`. Returns every event seen.
fn run(allow: bool) -> (Vec<PiEvent>, PathBuf) {
    let root = repo_root();
    let dir = std::env::temp_dir().join(format!("workmate-gate-{}-{allow}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let agent_dir = dir.join("agent");
    let cwd = dir.join("work");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let marker = dir.join("ran.txt");

    let model = FakeModel::start(&format!("touch {}", marker.display()));
    let models = serde_json::json!({
        "providers": { "fake": {
            "baseUrl": format!("http://127.0.0.1:{}/v1", model.port),
            "api": "openai-completions",
            "apiKey": "unused",
            "models": [{ "id": "fake-model" }]
        }}
    });
    std::fs::write(agent_dir.join("models.json"), models.to_string()).unwrap();

    let config = PiConfig {
        program: find_pi("", &[root.clone()]).expect("Pi is installed in pi/node_modules (cd pi && npm install --ignore-scripts)"),
        agent_dir,
        cwd,
        extensions: vec![root.join("pi/workmate-gate.ts"), root.join("pi/workmate-screens.ts")],
        provider: "fake".into(),
        model: "fake-model".into(),
        env: vec![("PI_OFFLINE".into(), "1".into())],
        persona_file: None,
    };
    let (tx, rx) = mpsc::channel();
    let pi = Pi::spawn(&config, move |event| {
        tx.send(event).ok();
    })
    .expect("pi starts");
    pi.prompt("go").unwrap();

    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let event = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap_or_else(|_| panic!("timed out; saw {events:#?}"));
        if let PiEvent::Gate { request_id, .. } = &event {
            pi.answer_gate(request_id, allow).unwrap();
        }
        let done = matches!(event, PiEvent::Settled { .. } | PiEvent::Exited(_));
        events.push(event);
        if done {
            break;
        }
    }
    pi.shutdown();
    (events, marker)
}

fn gate_requests(events: &[PiEvent]) -> Vec<(&str, &str)> {
    events
        .iter()
        .filter_map(|e| match e {
            PiEvent::Gate { tool, input, .. } => Some((tool.as_str(), input["command"].as_str().unwrap_or(""))),
            _ => None,
        })
        .collect()
}

#[test]
#[ignore = "needs Node.js and Pi installed in pi/"]
fn a_denied_command_never_runs() {
    let (events, marker) = run(false);
    let gates = gate_requests(&events);
    assert_eq!(gates.len(), 1, "the gate saw the tool call: {events:#?}");
    assert_eq!(gates[0].0, "bash");
    assert!(gates[0].1.starts_with("touch "), "{gates:?}");
    assert!(!marker.exists(), "the denied command must not have run");
    assert!(events.iter().any(|e| matches!(e, PiEvent::ToolEnd { tool, is_error: true, .. } if tool == "bash")), "the call ends as an error: {events:#?}");
    assert!(matches!(events.last(), Some(PiEvent::Settled { .. })), "{events:#?}");
}

#[test]
#[ignore = "needs Node.js and Pi installed in pi/"]
fn an_allowed_command_runs_and_the_reply_arrives() {
    let (events, marker) = run(true);
    assert_eq!(gate_requests(&events).len(), 1, "{events:#?}");
    assert!(marker.exists(), "the allowed command ran");
    let trouble: Vec<_> = events.iter().filter(|e| matches!(e, PiEvent::Diagnostic(text) if text.to_lowercase().contains("extension"))).collect();
    assert!(trouble.is_empty(), "both extensions load cleanly: {trouble:#?}");
    assert!(events.iter().any(|e| matches!(e, PiEvent::ToolEnd { tool, is_error: false, .. } if tool == "bash")), "{events:#?}");
    assert!(events.iter().any(|e| matches!(e, PiEvent::MessageEnd { text, error: None } if text == "All done.")), "{events:#?}");
}
