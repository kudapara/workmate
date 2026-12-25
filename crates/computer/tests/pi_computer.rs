//! End-to-end check of computer use against the real Pi agent and the real driver.
//!
//! A fake local model asks for the window list and then for the state of the first window. The
//! test checks that both calls pass Workmate's approval gate, reach the driver, that the
//! screenshot comes back to the model as an image, and that the rules for working on the screen
//! are in the system prompt the model is sent (they once went only where Pi never shows them).
//!
//! Needs Node.js, Pi installed in `pi/` (`cd pi && npm install --ignore-scripts`), a desktop
//! session with at least one window, and on macOS Accessibility and Screen Recording for the
//! terminal running the test. Run it with:
//! `cargo test -p workmate-computer --test pi_computer -- --ignored`

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use workmate_core::approval::{Decision, Policy};
use workmate_core::pi::{Pi, PiConfig, PiEvent, find_pi, write_mcp_config};
use workmate_core::session::{SCREEN_RULES, Screen, persona};

#[test]
#[ignore = "needs Node.js, Pi installed in pi/ and a desktop session"]
fn the_agent_reads_a_window_and_the_model_sees_the_screenshot() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let dir = std::env::temp_dir().join(format!("workmate-computer-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let agent_dir = dir.join("agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let log = dir.join("requests.jsonl");

    let mut model = Command::new("node")
        .arg(root.join("pi/test/fake-openai.mjs"))
        .env("FAKE_MODE", "computer")
        .env("FAKE_LOG", &log)
        .stdout(Stdio::piped())
        .spawn()
        .expect("node is installed");
    let mut port = String::new();
    BufReader::new(model.stdout.take().unwrap()).read_line(&mut port).unwrap();
    let models = json!({
        "providers": { "fake": {
            "baseUrl": format!("http://127.0.0.1:{}/v1", port.trim()),
            "api": "openai-completions",
            "apiKey": "unused",
            "models": [{ "id": "fake-model", "input": ["text", "image"] }]
        }}
    });
    std::fs::write(agent_dir.join("models.json"), models.to_string()).unwrap();
    // The same config the app writes, pointed at this crate's own server binary.
    write_mcp_config(&agent_dir, Path::new(env!("CARGO_BIN_EXE_workmate-computer")), &dir, true, "").unwrap();
    let mut config: Value = serde_json::from_str(&std::fs::read_to_string(agent_dir.join("mcp.json")).unwrap()).unwrap();
    config["mcpServers"].as_object_mut().unwrap().remove("workmate");
    config["mcpServers"]["computer"]["args"] = json!([]);
    std::fs::write(agent_dir.join("mcp.json"), config.to_string()).unwrap();

    let persona_file = agent_dir.join("workmate-persona.md");
    std::fs::write(&persona_file, persona("Mhofu", "eland", Screen::Looking)).unwrap();
    let config = PiConfig {
        program: find_pi("", &[root.clone()]).expect("Pi is installed in pi/node_modules (cd pi && npm install --ignore-scripts)"),
        agent_dir,
        cwd: dir.join("work"),
        extensions: vec![root.join("pi/workmate-gate.ts")],
        provider: "fake".into(),
        model: "fake-model".into(),
        env: vec![("PI_OFFLINE".into(), "1".into())],
        persona_file: Some(persona_file),
        session: Default::default(),
        thinking: String::new(),
    };
    let (tx, rx) = mpsc::channel();
    let pi = Pi::spawn(&config, move |event| {
        tx.send(event).ok();
    })
    .expect("pi starts");
    pi.prompt("go").unwrap();

    let policy = Policy::default();
    let mut events: Vec<PiEvent> = Vec::new();
    let mut gated: Vec<(String, Decision)> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let event = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap_or_else(|_| panic!("timed out; saw {events:#?}"));
        if let PiEvent::Gate { request_id, tool, input } = &event {
            let decision = policy.decide(tool, input);
            gated.push((tool.clone(), decision));
            pi.answer_gate(request_id, decision == Decision::Allow).unwrap();
        }
        let done = matches!(event, PiEvent::Settled { .. } | PiEvent::Exited(_));
        events.push(event);
        if done {
            break;
        }
    }
    pi.shutdown();
    model.kill().ok();
    model.wait().ok();

    let requests: Vec<Value> = std::fs::read_to_string(&log).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let trace = format!("requests: {requests:#?}\nevents: {events:#?}");
    let declared: Vec<&str> = requests[0]["tools"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(declared.contains(&"mcp__computer__get_window_state") && declared.contains(&"mcp__computer__click"), "the model is offered the tools directly: {declared:?}");
    assert_eq!(
        gated,
        [("mcp__computer__list_windows".to_owned(), Decision::Allow), ("mcp__computer__get_window_state".to_owned(), Decision::Allow)],
        "both calls passed the gate and looking was allowed\n{trace}"
    );
    let system = requests[0]["system"].as_str().unwrap_or("");
    assert!(system.contains(SCREEN_RULES), "the model is told how to work on the screen, in the prompt it actually reads: {system}");
    for tool in ["mcp__computer__list_windows", "mcp__computer__get_window_state"] {
        assert!(events.iter().any(|e| matches!(e, PiEvent::ToolEnd { tool: t, is_error: false, .. } if t == tool)), "{tool} succeeded\n{trace}");
    }
    assert!(requests.last().unwrap()["images"].as_u64().unwrap() >= 1, "the screenshot reached the model as an image\n{trace}");
    assert!(events.iter().any(|e| matches!(e, PiEvent::MessageEnd { text, error: None, .. } if text == "All done.")), "{trace}");
    std::fs::remove_dir_all(&dir).ok();
}
