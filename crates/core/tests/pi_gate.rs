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
        FakeModel::start_with(&[("FAKE_COMMAND", command)])
    }

    fn start_with(env: &[(&str, &str)]) -> FakeModel {
        let node = std::env::split_paths(workmate_core::pi::search_path()).map(|dir| dir.join("node")).find(|p| p.is_file()).expect("node is installed");
        let mut child = Command::new(node)
            .arg(repo_root().join("pi/test/fake-openai.mjs"))
            .envs(env.iter().copied())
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
        session: Default::default(),
        thinking: String::new(),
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
    assert!(events.iter().any(|e| matches!(e, PiEvent::MessageEnd { text, error: None, usage: None } if text == "All done.")), "{events:#?}");
}

/// The summary path, against the real Pi: a separate one-shot run with no tools returns the
/// model's sentence, and the model was sent the system prompt and the steps.
#[test]
#[ignore = "needs Node.js and Pi installed in pi/"]
fn a_one_shot_question_returns_the_models_answer() {
    use workmate_core::progress::{SUMMARY_SYSTEM, Step, summary_prompt};
    let root = repo_root();
    let dir = std::env::temp_dir().join(format!("workmate-oneshot-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let agent_dir = dir.join("agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let log = dir.join("asked.jsonl");
    let model = FakeModel::start_with(&[("FAKE_MODE", "text"), ("FAKE_REPLY", "Ran the tests and fixed one import."), ("FAKE_LOG", log.to_str().unwrap())]);
    let models = serde_json::json!({ "providers": { "fake": {
        "baseUrl": format!("http://127.0.0.1:{}/v1", model.port), "api": "openai-completions", "apiKey": "unused", "models": [{ "id": "fake-model" }]
    }}});
    std::fs::write(agent_dir.join("models.json"), models.to_string()).unwrap();
    let config = PiConfig {
        program: find_pi("", &[root.clone()]).expect("Pi is installed in pi/node_modules"),
        agent_dir,
        cwd: dir.join("work"),
        extensions: vec![root.join("pi/workmate-gate.ts")],
        provider: "fake".into(),
        model: "some-other-model".into(),
        env: vec![("PI_OFFLINE".into(), "1".into())],
        persona_file: None,
        session: Default::default(),
        thinking: String::new(),
    };
    let steps = [Step { what: "bash: cargo test".into(), failed: Some("1 test failed".into()) }, Step { what: "edit: src/lib.rs".into(), failed: None }];
    let answer = workmate_core::pi::one_shot(&config, "fake-model", SUMMARY_SYSTEM, &summary_prompt("fix the build", &steps), Duration::from_secs(60));
    assert_eq!(answer.as_deref(), Ok("Ran the tests and fixed one import."));
    let asked = std::fs::read_to_string(&log).unwrap();
    assert_eq!(asked.lines().filter(|l| l.contains("\"asked\"")).count(), 1, "one request, no tool round trips");
    assert!(asked.contains("\"tools\":[]"), "no tools are offered: {asked}");
    assert!(asked.contains("one-sentence summaries") && asked.contains("1. bash: cargo test (FAILED: 1 test failed)"), "{asked}");
    // No program to run: an error with a reason, not a hang or an empty answer.
    let broken = PiConfig { program: dir.join("no-such-pi"), ..config.clone() };
    let failed = workmate_core::pi::one_shot(&broken, "fake-model", SUMMARY_SYSTEM, "x", Duration::from_secs(10));
    assert!(failed.as_ref().is_err_and(|why| why.contains("could not start Pi")), "{failed:?}");
    std::fs::remove_dir_all(&dir).ok();
}

/// Sessions, against the real Pi: a conversation's agent file is reported, reopening it gives the
/// model the earlier turns, and a new session does not.
#[test]
#[ignore = "needs Node.js and Pi installed in pi/"]
fn a_reopened_session_carries_its_context_and_a_new_one_does_not() {
    use workmate_core::pi::PiSession;
    let root = repo_root();
    let dir = std::env::temp_dir().join(format!("workmate-resume-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let agent_dir = dir.join("agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let log = dir.join("asked.jsonl");
    let model = FakeModel::start_with(&[("FAKE_MODE", "text"), ("FAKE_REPLY", "Noted."), ("FAKE_LOG", log.to_str().unwrap())]);
    let models = serde_json::json!({ "providers": { "fake": {
        "baseUrl": format!("http://127.0.0.1:{}/v1", model.port), "api": "openai-completions", "apiKey": "unused", "models": [{ "id": "fake-model" }]
    }}});
    std::fs::write(agent_dir.join("models.json"), models.to_string()).unwrap();
    let config = |session: PiSession| PiConfig {
        program: find_pi("", &[root.clone()]).expect("Pi is installed in pi/node_modules"),
        agent_dir: agent_dir.clone(),
        cwd: dir.join("work"),
        extensions: vec![root.join("pi/workmate-gate.ts")],
        provider: "fake".into(),
        model: "fake-model".into(),
        env: vec![("PI_OFFLINE".into(), "1".into())],
        persona_file: None,
        session,
        thinking: String::new(),
    };
    // One turn in the given session; returns the session file Pi reports afterwards.
    let turn = |session: PiSession, words: &str| -> Option<String> {
        let (send, receive) = mpsc::channel();
        let pi = Pi::spawn(&config(session), move |event| {
            send.send(event).ok();
        })
        .expect("Pi starts");
        pi.prompt(words).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut file = None;
        let mut settled = false;
        while Instant::now() < deadline && !(settled && file.is_some()) {
            match receive.recv_timeout(Duration::from_millis(200)) {
                Ok(PiEvent::Settled { .. }) => {
                    settled = true;
                    pi.get_state().unwrap();
                }
                Ok(PiEvent::SessionState { session_file, .. }) => file = session_file,
                _ => {}
            }
        }
        pi.shutdown();
        assert!(settled, "the turn finished");
        file
    };
    let asked = |nth: usize| -> String { std::fs::read_to_string(&log).unwrap().lines().filter(|l| l.contains("\"asked\"")).nth(nth).unwrap_or_default().to_owned() };

    let first = turn(PiSession::New, "The launch code word is PANGOLIN.").expect("Pi reports its session file");
    assert!(Path::new(&first).is_file(), "and the file exists: {first}");
    // The file reads as a Workmate conversation.
    let (_, stored) = workmate_core::sessions::read_pi_session(Path::new(&first)).unwrap();
    let said: Vec<&str> = stored.lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(said, ["The launch code word is PANGOLIN.", "Noted."]);

    let resumed = turn(PiSession::Resume(first.clone().into()), "What was the code word?");
    assert_eq!(resumed.as_deref(), Some(first.as_str()), "the same file is continued");
    assert!(asked(1).contains("PANGOLIN") && asked(1).contains("What was the code word?"), "the model is sent the earlier turn: {}", asked(1));

    let fresh = turn(PiSession::New, "Anything to remember?").expect("a new session has its own file");
    assert_ne!(fresh, first);
    assert!(!asked(2).contains("PANGOLIN"), "a new session starts clean: {}", asked(2));
    std::fs::remove_dir_all(&dir).ok();
}
